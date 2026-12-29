use std::{sync::LazyLock, time::Duration};

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::{
    gmail::{self, Endpoints, GmailAuth, SHEETS_SCOPE},
    google::{self, Api},
    jobs::http_client,
    tracker::spreadsheet_id,
};

/// Google Sheets endpoints, replaceable in tests.
#[derive(Clone, Debug)]
pub struct SheetsEndpoints {
    pub google: Endpoints,
    pub api: String,
}

impl Default for SheetsEndpoints {
    fn default() -> Self {
        Self { google: Endpoints::default(), api: "https://sheets.googleapis.com/v4/spreadsheets/".into() }
    }
}

/// What to read: a sheet link or id, and optionally a tab and an A1 range inside it.
#[derive(Clone, Debug, Default)]
pub struct SheetRequest<'a> {
    pub link: &'a str,
    pub tab: Option<&'a str>,
    pub range: Option<&'a str>,
    pub max_rows: usize,
}

/// The rows read from one tab; `more` is true when the tab has rows past `max_rows`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SheetRows {
    pub title: String,
    pub tabs: Vec<String>,
    pub tab: String,
    pub rows: Vec<Vec<String>>,
    pub more: bool,
}

/// Longest text a single cell keeps, so one huge cell cannot fill the bot's context.
const MAX_CELL: usize = 2_000;

struct Tab {
    id: i64,
    title: String,
}

fn gid(link: &str) -> Option<i64> {
    static GID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[#&?]gid=(\d+)").unwrap());
    GID.captures(link).and_then(|c| c[1].parse().ok())
}

fn quoted(tab: &str) -> String {
    format!("'{}'", tab.replace('\'', "''"))
}

fn cell(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    match text.char_indices().nth(MAX_CELL) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

async fn get(url: &str, query: &[(&str, &str)], token: &str, account: &str) -> Result<Value> {
    let response = http_client().get(url).query(query).bearer_auth(token).timeout(Duration::from_secs(30)).send().await?;
    let status = response.status().as_u16();
    if status == 200 {
        return Ok(response.json().await?);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let message = body.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
    if message.contains("has not been used in project") || message.contains("is disabled") {
        bail!(
            "The Google Sheets API is turned off for your Google Cloud project. Turn it on at \
             https://console.cloud.google.com/apis/library/sheets.googleapis.com, then try again."
        );
    }
    match status {
        401 => bail!("Google sign-in expired. Reconnect Google in Connectors."),
        403 if message.contains("scope") => bail!("Reconnect Google in Connectors and allow Silas to read Google Sheets."),
        403 | 404 => bail!("{account} cannot open this sheet. Check the link, or share the sheet with {account}."),
        400 if !message.is_empty() => bail!("Google Sheets: {message}"),
        _ => bail!("Google Sheets returned HTTP {status}."),
    }
}

const API: Api = Api { product: "Google Sheets", library: "sheets.googleapis.com" };

/// Proves the Sheets API answers for this sign-in. Sheets has no call that needs no sheet, so this
/// asks for one that does not exist and takes Google's "not found" as the answer.
pub async fn check(auth: &GmailAuth, endpoints: &SheetsEndpoints) -> Result<()> {
    let session = google::session(auth, SHEETS_SCOPE, API, &endpoints.google).await?;
    let request = http_client().get(format!("{}silas-connection-check", endpoints.api)).query(&[("fields", "spreadsheetId")]);
    google::reachable(request, API, &session).await
}

/// One tab of a sheet, opened with the person's Google sign-in.
struct Opened {
    token: String,
    account: String,
    base: String,
    title: String,
    tabs: Vec<Tab>,
    chosen: usize,
}

impl Opened {
    fn tab(&self) -> &str {
        &self.tabs[self.chosen].title
    }

    fn range_url(&self, range: Option<&str>) -> String {
        let range = match range.map(str::trim).filter(|r| !r.is_empty()) {
            Some(cells) => format!("{}!{cells}", quoted(self.tab())),
            None => quoted(self.tab()),
        };
        let encoded: String = url::form_urlencoded::byte_serialize(range.as_bytes()).collect();
        format!("{}/values/{}", self.base, encoded.replace('+', "%20"))
    }
}

async fn open(auth: &GmailAuth, link: &str, tab: Option<&str>, edit: bool, endpoints: &SheetsEndpoints) -> Result<Opened> {
    let credential = match auth {
        GmailAuth::OAuth(credential) => credential,
        GmailAuth::AppPassword(_) => {
            bail!("Google Sheets needs the Google sign-in. In Settings > Connectors, open Google and choose Connect with Google instead of an app password.")
        }
    };
    if edit && !credential.can_edit_sheets() {
        bail!("Reconnect Google in Connectors and allow Silas to edit Google Sheets.");
    }
    if !credential.can_read_sheets() {
        bail!("Reconnect Google in Connectors and allow Silas to read Google Sheets.");
    }
    let id = spreadsheet_id(link).ok_or_else(|| anyhow!("That is not a Google Sheets link. Expected https://docs.google.com/spreadsheets/d/…"))?;
    let token = gmail::access_token(credential, &endpoints.google).await?;
    let account = if credential.email.is_empty() { "Your Google account".to_owned() } else { credential.email.clone() };
    let base = format!("{}{id}", endpoints.api);

    let meta = get(&base, &[("fields", "properties.title,sheets.properties(sheetId,title)")], &token, &account).await?;
    let tabs: Vec<Tab> = meta
        .get("sheets")
        .and_then(Value::as_array)
        .map(|sheets| {
            sheets
                .iter()
                .filter_map(|s| {
                    let p = s.get("properties")?;
                    Some(Tab { id: p.get("sheetId").and_then(Value::as_i64).unwrap_or(0), title: p.get("title")?.as_str()?.to_owned() })
                })
                .collect()
        })
        .unwrap_or_default();
    let chosen = match tab {
        Some(name) => tabs
            .iter()
            .position(|t| t.title.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| anyhow!("This sheet has no tab named \"{name}\". Its tabs: {}.", tabs.iter().map(|t| t.title.as_str()).collect::<Vec<_>>().join(", ")))?,
        None => match gid(link).and_then(|g| tabs.iter().position(|t| t.id == g)) {
            Some(at) => at,
            None if tabs.is_empty() => bail!("This sheet has no tabs."),
            None => 0,
        },
    };
    let title = meta.pointer("/properties/title").and_then(Value::as_str).unwrap_or("").to_owned();
    Ok(Opened { token, account, base, title, tabs, chosen })
}

/// Reads rows from a Google Sheet with the person's Google sign-in.
pub async fn read(auth: &GmailAuth, request: &SheetRequest<'_>, endpoints: &SheetsEndpoints) -> Result<SheetRows> {
    let sheet = open(auth, request.link, request.tab, false, endpoints).await?;
    let values = get(&sheet.range_url(request.range), &[("majorDimension", "ROWS")], &sheet.token, &sheet.account).await?;
    let all = values.get("values").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let limit = request.max_rows.max(1);
    let rows = all
        .iter()
        .take(limit)
        .map(|row| row.as_array().map(|cells| cells.iter().map(cell).collect()).unwrap_or_default())
        .collect();
    Ok(SheetRows {
        tabs: sheet.tabs.iter().map(|t| t.title.clone()).collect(),
        tab: sheet.tab().to_owned(),
        title: sheet.title,
        rows,
        more: all.len() > limit,
    })
}

/// How a write lands: after the last row of the table, or over the cells of a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteMode {
    Append,
    Overwrite,
}

/// Rows to write to one tab of a sheet.
#[derive(Clone, Debug)]
pub struct SheetWrite<'a> {
    pub link: &'a str,
    pub tab: Option<&'a str>,
    pub range: Option<&'a str>,
    pub rows: Vec<Vec<String>>,
    pub mode: WriteMode,
}

/// Longest write in cells, so a runaway call cannot fill a sheet.
pub const MAX_WRITE_CELLS: usize = 10_000;

/// Writes rows to a Google Sheet as if typed, so formulas and dates work. Returns a line saying
/// what changed.
pub async fn write(auth: &GmailAuth, request: &SheetWrite<'_>, endpoints: &SheetsEndpoints) -> Result<String> {
    let cells: usize = request.rows.iter().map(Vec::len).sum();
    if cells == 0 {
        bail!("Give at least one row with one cell to write.");
    }
    if cells > MAX_WRITE_CELLS {
        bail!("That is {cells} cells; write at most {MAX_WRITE_CELLS} at a time.");
    }
    if request.mode == WriteMode::Overwrite && request.range.is_none_or(|r| r.trim().is_empty()) {
        bail!("Say which cells to overwrite with a range such as A2:D2.");
    }
    let sheet = open(auth, request.link, request.tab, true, endpoints).await?;
    let url = sheet.range_url(request.range);
    let body = serde_json::json!({"majorDimension": "ROWS", "values": request.rows});
    let builder = match request.mode {
        WriteMode::Append => http_client()
            .post(format!("{url}:append"))
            .query(&[("valueInputOption", "USER_ENTERED"), ("insertDataOption", "INSERT_ROWS")]),
        WriteMode::Overwrite => http_client().put(&url).query(&[("valueInputOption", "USER_ENTERED")]),
    };
    let session = google::Session { token: sheet.token.clone(), account: sheet.account.clone() };
    let not_found = "cannot edit this sheet. Check the link, or ask its owner to give you edit access.";
    let answer = google::send(builder.json(&body), API, &session, not_found).await?;
    let updated = answer.pointer("/updates/updatedRange").or_else(|| answer.get("updatedRange")).and_then(Value::as_str).unwrap_or(sheet.tab());
    let rows = request.rows.len();
    let what = if rows == 1 { "1 row".to_owned() } else { format!("{rows} rows") };
    Ok(match request.mode {
        WriteMode::Append => format!("Added {what} to \"{}\" at {updated}.", sheet.title),
        WriteMode::Overwrite => format!("Wrote {what} to \"{}\" at {updated}.", sheet.title),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gmail::OAuthCredential, imap::AppPassword, test_http};
    use serde_json::json;

    fn signed_in(scope: &str) -> GmailAuth {
        GmailAuth::OAuth(OAuthCredential {
            google_id: "id".into(),
            google_secret: "secret".into(),
            google_token: "refresh".into(),
            email: "me@gmail.com".into(),
            scope: scope.into(),
        })
    }

    async fn google() -> SheetsEndpoints {
        let base = test_http::serve(|req| match req.target.as_str() {
            "/token" => (200, json!({"access_token": "tok"}).to_string()),
            t if t.starts_with("/sheets/abc?") => (
                200,
                json!({"properties": {"title": "Jobs"}, "sheets": [
                    {"properties": {"sheetId": 0, "title": "Notes"}},
                    {"properties": {"sheetId": 77, "title": "My Applications"}}
                ]})
                .to_string(),
            ),
            "/sheets/abc/values/%27My%20Applications%27?majorDimension=ROWS" => {
                assert!(req.headers.contains("authorization: Bearer tok"));
                (200, json!({"values": [["Company", "Role"], ["Acme", "Data Analyst"], ["Beta", "Engineer", 3]]}).to_string())
            }
            "/sheets/abc/values/%27Notes%27%21A1%3AB2?majorDimension=ROWS" => (200, json!({"values": [["x"]]}).to_string()),
            "/sheets/private?fields=properties.title%2Csheets.properties%28sheetId%2Ctitle%29" => (403, json!({"error": {"message": "The caller does not have permission"}}).to_string()),
            "/sheets/off?fields=properties.title%2Csheets.properties%28sheetId%2Ctitle%29" => (
                403,
                json!({"error": {"message": "Google Sheets API has not been used in project 1 before or it is disabled."}}).to_string(),
            ),
            _ => (500, String::new()),
        })
        .await;
        SheetsEndpoints {
            google: Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: String::new() },
            api: format!("{base}/sheets/"),
        }
    }

    #[tokio::test]
    async fn reads_the_tab_in_the_link_and_stops_at_max_rows() {
        let endpoints = google().await;
        let auth = signed_in(gmail::SHEETS_SCOPE);
        let link = "https://docs.google.com/spreadsheets/d/abc/edit#gid=77";
        let read = read(&auth, &SheetRequest { link, max_rows: 2, ..Default::default() }, &endpoints).await.unwrap();
        assert_eq!(read.title, "Jobs");
        assert_eq!(read.tabs, ["Notes", "My Applications"]);
        assert_eq!(read.tab, "My Applications");
        assert_eq!(read.rows, [["Company", "Role"], ["Acme", "Data Analyst"]]);
        assert!(read.more);
        let all = super::read(&auth, &SheetRequest { link, max_rows: 10, ..Default::default() }, &endpoints).await.unwrap();
        assert_eq!(all.rows[2], ["Beta", "Engineer", "3"]);
        assert!(!all.more);
    }

    #[tokio::test]
    async fn reads_a_named_tab_and_range() {
        let endpoints = google().await;
        let auth = signed_in(gmail::SHEETS_SCOPE);
        let request = SheetRequest { link: "abc", tab: Some("notes"), range: Some("A1:B2"), max_rows: 10 };
        assert_eq!(read(&auth, &request, &endpoints).await.unwrap().rows, [["x"]]);
        let missing = SheetRequest { tab: Some("Budget"), ..request };
        assert!(read(&auth, &missing, &endpoints).await.unwrap_err().to_string().contains("Its tabs: Notes, My Applications."));
    }

    #[tokio::test]
    async fn explains_what_to_fix_when_the_sheet_cannot_be_read() {
        let endpoints = google().await;
        let request = |link| SheetRequest { link, max_rows: 10, ..Default::default() };
        let error = |auth: GmailAuth, link: &'static str| {
            let endpoints = endpoints.clone();
            async move { read(&auth, &request(link), &endpoints).await.unwrap_err().to_string() }
        };
        assert!(error(signed_in(gmail::READ_SCOPE), "abc").await.contains("allow Silas to read Google Sheets"));
        let password = GmailAuth::AppPassword(AppPassword { email: "me@gmail.com".into(), app_password: "pw".into() });
        assert!(error(password, "abc").await.contains("needs the Google sign-in"));
        let auth = signed_in(gmail::SHEETS_SCOPE);
        assert!(error(auth.clone(), "https://example.com/x").await.contains("not a Google Sheets link"));
        assert!(error(auth.clone(), "private").await.contains("share the sheet with me@gmail.com"));
        assert!(error(auth, "off").await.contains("sheets.googleapis.com"));
    }

    async fn sheets_api(turned_on: bool) -> SheetsEndpoints {
        let base = test_http::serve(move |req| match req.target.as_str() {
            "/token" => (200, json!({"access_token": "tok"}).to_string()),
            _ if turned_on => (404, json!({"error": {"message": "Requested entity was not found."}}).to_string()),
            _ => (403, json!({"error": {"message": "Google Sheets API has not been used in project 1 before or it is disabled."}}).to_string()),
        })
        .await;
        SheetsEndpoints { google: Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: String::new() }, api: format!("{base}/sheets/") }
    }

    #[tokio::test]
    async fn the_check_passes_only_when_the_api_is_turned_on() {
        let auth = signed_in(gmail::SHEETS_SCOPE);
        assert!(check(&auth, &sheets_api(true).await).await.is_ok());
        let off = check(&auth, &sheets_api(false).await).await.unwrap_err().to_string();
        assert!(off.contains("turned off") && off.contains("apis/library/sheets.googleapis.com"), "{off}");
    }


    async fn writable() -> SheetsEndpoints {
        let base = test_http::serve(|req| match (req.method.as_str(), req.target.as_str()) {
            (_, "/token") => (200, json!({"access_token": "tok"}).to_string()),
            ("GET", t) if t.starts_with("/sheets/abc?") => (
                200,
                json!({"properties": {"title": "Jobs"}, "sheets": [{"properties": {"sheetId": 0, "title": "Applied"}}]}).to_string(),
            ),
            ("POST", "/sheets/abc/values/%27Applied%27:append?valueInputOption=USER_ENTERED&insertDataOption=INSERT_ROWS") => {
                assert!(req.body.contains(r#""values":[["Acme","Analyst"]]"#), "{}", req.body);
                (200, json!({"updates": {"updatedRange": "Applied!A7:B7"}}).to_string())
            }
            ("PUT", "/sheets/abc/values/%27Applied%27%21C2?valueInputOption=USER_ENTERED") => (200, json!({"updatedRange": "Applied!C2"}).to_string()),
            ("GET", t) if t.starts_with("/sheets/viewonly?") => (200, json!({"properties": {"title": "Theirs"}, "sheets": [{"properties": {"sheetId": 0, "title": "A"}}]}).to_string()),
            ("POST", _) => (403, json!({"error": {"message": "The caller does not have permission"}}).to_string()),
            _ => (500, String::new()),
        })
        .await;
        SheetsEndpoints { google: Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: String::new() }, api: format!("{base}/sheets/") }
    }

    #[tokio::test]
    async fn appends_rows_and_overwrites_a_range() {
        let endpoints = writable().await;
        let auth = signed_in(gmail::SHEETS_EDIT_SCOPE);
        let row = |cells: &[&str]| cells.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let append = SheetWrite { link: "abc", tab: None, range: None, rows: vec![row(&["Acme", "Analyst"])], mode: WriteMode::Append };
        assert_eq!(write(&auth, &append, &endpoints).await.unwrap(), "Added 1 row to \"Jobs\" at Applied!A7:B7.");
        let overwrite = SheetWrite { range: Some("C2"), rows: vec![row(&["Interview"])], mode: WriteMode::Overwrite, ..append.clone() };
        assert_eq!(write(&auth, &overwrite, &endpoints).await.unwrap(), "Wrote 1 row to \"Jobs\" at Applied!C2.");

        let no_range = SheetWrite { range: None, ..overwrite.clone() };
        assert!(write(&auth, &no_range, &endpoints).await.unwrap_err().to_string().contains("which cells"));
        let empty = SheetWrite { rows: vec![], ..append.clone() };
        assert!(write(&auth, &empty, &endpoints).await.is_err());
        let theirs = SheetWrite { link: "viewonly", ..append.clone() };
        assert!(write(&auth, &theirs, &endpoints).await.unwrap_err().to_string().contains("me@gmail.com cannot edit this sheet"));
        let read_only = write(&signed_in(gmail::SHEETS_SCOPE), &append, &endpoints).await.unwrap_err().to_string();
        assert!(read_only.contains("allow Silas to edit Google Sheets"), "{read_only}");
    }
}
