use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    gmail::{Endpoints, GmailAuth, CALENDAR_SCOPE},
    google::{self, Api, Session},
    jobs::http_client,
};

const API: Api = Api { product: "Google Calendar", library: "calendar-json.googleapis.com" };
const NOT_FOUND: &str = "cannot open this calendar.";

#[derive(Clone, Debug)]
pub struct CalendarEndpoints {
    pub google: Endpoints,
    pub api: String,
}

impl Default for CalendarEndpoints {
    fn default() -> Self {
        Self { google: Endpoints::default(), api: "https://www.googleapis.com/calendar/v3/".into() }
    }
}

/// A time the person or bot wrote: a date for all day, or a date and time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum When {
    Day(NaiveDate),
    At(DateTime<chrono::FixedOffset>),
}

impl When {
    /// Reads `2026-12-20`, `2026-12-20T09:00` (this computer's time zone) or an RFC 3339 time.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if let Ok(at) = DateTime::parse_from_rfc3339(text) {
            return Ok(Self::At(at));
        }
        if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            return Ok(Self::Day(day));
        }
        let naive = ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"]
            .iter()
            .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
            .ok_or_else(|| anyhow!("Write times like 2026-12-20T09:00 or 2026-12-20, not \"{text}\"."))?;
        let local = Local.from_local_datetime(&naive).earliest().ok_or_else(|| anyhow!("{text} does not exist in this time zone."))?;
        Ok(Self::At(local.fixed_offset()))
    }

    fn start_of(&self) -> DateTime<chrono::FixedOffset> {
        match self {
            Self::At(at) => *at,
            Self::Day(day) => Local.from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap()).earliest().unwrap_or_else(Local::now).fixed_offset(),
        }
    }

    fn body(&self) -> Value {
        match self {
            Self::Day(day) => json!({"date": day.format("%Y-%m-%d").to_string()}),
            Self::At(at) => json!({"dateTime": at.to_rfc3339()}),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Event {
    pub id: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub location: String,
    pub link: String,
}

fn moment(value: Option<&Value>) -> String {
    value.and_then(|v| v.get("dateTime").or_else(|| v.get("date"))).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn event(value: &Value) -> Event {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    Event {
        id: text("id"),
        title: text("summary"),
        start: moment(value.get("start")),
        end: moment(value.get("end")),
        location: text("location"),
        link: text("htmlLink"),
    }
}

async fn open(auth: &GmailAuth, endpoints: &CalendarEndpoints) -> Result<Session> {
    google::session(auth, CALENDAR_SCOPE, API, &endpoints.google).await
}

/// Proves the Calendar API answers for this sign-in.
pub async fn check(auth: &GmailAuth, endpoints: &CalendarEndpoints) -> Result<()> {
    let session = open(auth, endpoints).await?;
    let request = http_client().get(format!("{}calendars/primary/events", endpoints.api)).query(&[("maxResults", "1")]);
    google::reachable(request, API, &session).await
}

/// Events on the primary calendar from `from` (default now) to `to` (default a week later).
pub async fn list(auth: &GmailAuth, from: Option<&str>, to: Option<&str>, search: Option<&str>, max: usize, endpoints: &CalendarEndpoints) -> Result<Vec<Event>> {
    let start = from.map(When::parse).transpose()?.map(|w| w.start_of()).unwrap_or_else(|| Local::now().fixed_offset());
    let end = to.map(When::parse).transpose()?.map(|w| w.start_of()).unwrap_or(start + Duration::days(7));
    if end <= start {
        bail!("The end of the range must come after its start.");
    }
    let session = open(auth, endpoints).await?;
    let (min, max_time, size) = (start.to_rfc3339(), end.to_rfc3339(), max.clamp(1, 100).to_string());
    let mut query = vec![
        ("timeMin", min.as_str()),
        ("timeMax", max_time.as_str()),
        ("singleEvents", "true"),
        ("orderBy", "startTime"),
        ("maxResults", size.as_str()),
    ];
    if let Some(words) = search.map(str::trim).filter(|s| !s.is_empty()) {
        query.push(("q", words));
    }
    let request = http_client().get(format!("{}calendars/primary/events", endpoints.api)).query(&query);
    let found = google::send(request, API, &session, NOT_FOUND).await?;
    Ok(found.get("items").and_then(Value::as_array).map(|items| items.iter().map(event).collect()).unwrap_or_default())
}

/// An event to add to the primary calendar.
#[derive(Clone, Debug, Default)]
pub struct NewEvent<'a> {
    pub title: &'a str,
    pub start: &'a str,
    pub end: Option<&'a str>,
    pub description: Option<&'a str>,
    pub location: Option<&'a str>,
}

/// Adds an event; without an end it lasts an hour, or the whole day for a date.
pub async fn create(auth: &GmailAuth, new: &NewEvent<'_>, endpoints: &CalendarEndpoints) -> Result<Event> {
    let start = When::parse(new.start)?;
    let end = match (new.end.map(When::parse).transpose()?, &start) {
        (Some(end), _) => end,
        (None, When::Day(day)) => When::Day(day.succ_opt().ok_or_else(|| anyhow!("That date is out of range."))?),
        (None, When::At(at)) => When::At(*at + Duration::hours(1)),
    };
    if matches!(start, When::Day(_)) != matches!(end, When::Day(_)) {
        bail!("Give both start and end as dates, or both as times.");
    }
    if end.start_of() <= start.start_of() {
        bail!("The event must end after it starts.");
    }
    let mut body = json!({"summary": new.title.trim(), "start": start.body(), "end": end.body()});
    if let Some(text) = new.description.filter(|t| !t.trim().is_empty()) {
        body["description"] = json!(text);
    }
    if let Some(text) = new.location.filter(|t| !t.trim().is_empty()) {
        body["location"] = json!(text);
    }
    let session = open(auth, endpoints).await?;
    let request = http_client().post(format!("{}calendars/primary/events", endpoints.api)).json(&body);
    Ok(event(&google::send(request, API, &session, NOT_FOUND).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gmail::OAuthCredential, test_http};

    fn signed_in(scope: &str) -> GmailAuth {
        GmailAuth::OAuth(OAuthCredential { email: "me@gmail.com".into(), google_token: "r".into(), scope: scope.into(), ..OAuthCredential::default() })
    }

    async fn google() -> CalendarEndpoints {
        let base = test_http::serve(|req| match (req.method.as_str(), req.target.as_str()) {
            (_, "/token") => (200, json!({"access_token": "tok"}).to_string()),
            ("GET", t) if t.starts_with("/cal/calendars/primary/events?timeMin=2026-12-20T00%3A00%3A00%2B11%3A00") => {
                assert!(t.contains("singleEvents=true") && t.contains("q=interview"), "{t}");
                (200, json!({"items": [{"id": "e1", "summary": "Interview", "start": {"dateTime": "2026-12-21T10:00:00+11:00"}, "end": {"dateTime": "2026-12-21T11:00:00+11:00"}}]}).to_string())
            }
            ("POST", "/cal/calendars/primary/events") => {
                let sent: Value = serde_json::from_str(&req.body).unwrap();
                assert_eq!(sent["end"]["dateTime"], "2026-12-22T15:00:00+11:00");
                (200, json!({"id": "e2", "summary": sent["summary"], "start": sent["start"], "end": sent["end"], "htmlLink": "https://calendar.google.com/e2"}).to_string())
            }
            _ => (500, String::new()),
        })
        .await;
        CalendarEndpoints { google: Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: String::new() }, api: format!("{base}/cal/") }
    }

    #[test]
    fn times_read_as_dates_or_moments() {
        assert_eq!(When::parse("2026-12-20").unwrap(), When::Day(NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()));
        assert_eq!(When::parse("2026-12-20T09:00:00+11:00").unwrap().body(), json!({"dateTime": "2026-12-20T09:00:00+11:00"}));
        assert!(matches!(When::parse("2026-12-20T09:00").unwrap(), When::At(_)));
        assert!(When::parse("next tuesday").unwrap_err().to_string().contains("2026-12-20T09:00"));
    }

    #[tokio::test]
    async fn lists_events_and_adds_one_an_hour_long() {
        let endpoints = google().await;
        let auth = signed_in(CALENDAR_SCOPE);
        let found = list(&auth, Some("2026-12-20T00:00:00+11:00"), Some("2026-12-27T00:00:00+11:00"), Some("interview"), 10, &endpoints).await.unwrap();
        assert_eq!(found[0].title, "Interview");
        let new = NewEvent { title: "Follow up with Acme", start: "2026-12-22T14:00:00+11:00", ..Default::default() };
        let made = create(&auth, &new, &endpoints).await.unwrap();
        assert_eq!((made.title.as_str(), made.link.as_str()), ("Follow up with Acme", "https://calendar.google.com/e2"));
        let backwards = NewEvent { end: Some("2026-12-22T13:00:00+11:00"), ..new.clone() };
        assert!(create(&auth, &backwards, &endpoints).await.unwrap_err().to_string().contains("end after it starts"));
        let mixed = NewEvent { end: Some("2026-12-23"), ..new };
        assert!(create(&auth, &mixed, &endpoints).await.is_err());
        assert!(list(&signed_in(crate::gmail::READ_SCOPE), None, None, None, 5, &endpoints).await.unwrap_err().to_string().contains("Google Calendar"));
    }
}
