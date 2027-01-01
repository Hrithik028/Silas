use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;

use anyhow::{bail, ensure, Context, Result};
use chrono::{
    DateTime, Datelike, Days, LocalResult, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta,
    TimeZone, Utc, Weekday,
};
pub use chrono_tz::Tz;
use croner::parser::{CronParser, Seconds};
use croner::Cron;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::model::{Autonomy, Routine};
use crate::store::Store;

/// The shortest interval a routine may repeat at.
pub const MIN_INTERVAL_MINUTES: u32 = 5;
/// Runs kept per routine; older ones are pruned when a run starts.
pub const RUNS_KEPT_PER_ROUTINE: usize = 200;
/// Failed runs in a row after which a routine pauses itself.
pub const FAILURES_BEFORE_PAUSE: u32 = 3;
pub const AUTO_PAUSE_REASON: &str =
    "Paused after 3 failed runs in a row. Turn it back on to try again.";

const DEFAULT_TIME: ClockTime = ClockTime { hour: 9, minute: 0 };
const MINUTES_PER_DAY: u32 = 1440;
const MINUTES_PER_WEEK: u32 = 7 * MINUTES_PER_DAY;
const MAX_INTERVAL_MINUTES: u32 = 366 * MINUTES_PER_DAY;
const MAX_TIMES_PER_DAY: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Day {
    pub const ALL: [Day; 7] = [
        Day::Mon,
        Day::Tue,
        Day::Wed,
        Day::Thu,
        Day::Fri,
        Day::Sat,
        Day::Sun,
    ];
    pub const WEEKDAYS: [Day; 5] = [Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri];
    pub const WEEKEND: [Day; 2] = [Day::Sat, Day::Sun];

    pub fn from_weekday(weekday: Weekday) -> Day {
        Day::ALL[weekday.num_days_from_monday() as usize]
    }

    pub fn weekday(self) -> Weekday {
        match self {
            Day::Mon => Weekday::Mon,
            Day::Tue => Weekday::Tue,
            Day::Wed => Weekday::Wed,
            Day::Thu => Weekday::Thu,
            Day::Fri => Weekday::Fri,
            Day::Sat => Weekday::Sat,
            Day::Sun => Weekday::Sun,
        }
    }

    /// Dusk numbers weekdays from Sunday = 0.
    fn from_sunday_zero(number: i64) -> Option<Day> {
        let index = usize::try_from(number).ok().filter(|n| *n < 7)?;
        Some(Day::ALL[(index + 6) % 7])
    }

    fn plural(self) -> &'static str {
        match self {
            Day::Mon => "Mondays",
            Day::Tue => "Tuesdays",
            Day::Wed => "Wednesdays",
            Day::Thu => "Thursdays",
            Day::Fri => "Fridays",
            Day::Sat => "Saturdays",
            Day::Sun => "Sundays",
        }
    }
}

/// A wall-clock time of day, written `"HH:MM"` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ClockTime {
    pub hour: u8,
    pub minute: u8,
}

impl ClockTime {
    pub fn new(hour: u8, minute: u8) -> Option<ClockTime> {
        (hour < 24 && minute < 60).then_some(ClockTime { hour, minute })
    }

    fn minutes(self) -> u32 {
        u32::from(self.hour) * 60 + u32::from(self.minute)
    }

    fn naive(self) -> NaiveTime {
        NaiveTime::from_hms_opt(self.hour.into(), self.minute.into(), 0).unwrap_or(NaiveTime::MIN)
    }
}

impl FromStr for ClockTime {
    type Err = ParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || ParseError(format!("“{text}” is not a time; write it as HH:MM"));
        let (hour, minute) = text.trim().split_once(':').ok_or_else(invalid)?;
        let digits = |part: &str, max_len| {
            (!part.is_empty() && part.len() <= max_len && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u8>().ok())
                .flatten()
        };
        let (Some(hour), Some(minute)) = (digits(hour, 2), digits(minute, 2)) else {
            return Err(invalid());
        };
        if text.trim().len() < 4 || hour > 23 || minute > 59 {
            return Err(invalid());
        }
        Ok(ClockTime { hour, minute })
    }
}

impl TryFrom<String> for ClockTime {
    type Error = ParseError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<ClockTime> for String {
    fn from(time: ClockTime) -> String {
        time.to_string()
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// Wall-clock hours an interval runs in. `end` is included. An `end` at or before `start`
/// runs past midnight into the next day; `days` are the days the window starts on (empty: every day).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub start: ClockTime,
    pub end: ClockTime,
    #[serde(default)]
    pub days: Vec<Day>,
}

/// When a routine runs. Every variant has an IANA `timezone`; empty means the computer's own zone.
///
/// Daylight saving: a wall-clock time the clocks skip runs at the first minute after the jump;
/// a time that happens twice runs once, at its first occurrence. `Cron` follows croner's
/// equivalent rules (interval patterns such as `*/15` also run in the repeated hour).
/// `Monthly.day` past a month's end runs on its last day. Timestamps are milliseconds since the
/// Unix epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    Once {
        at: i64,
        #[serde(default)]
        timezone: String,
    },
    /// Without a `window` and an `anchor_at`, slots start at local midnight each day. With an
    /// `anchor_at`, slots are `anchor_at + k * every_minutes`, kept on the same wall-clock time
    /// when `every_minutes` is a whole number of days. A `window` ignores `anchor_at`.
    Interval {
        every_minutes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<Window>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_at: Option<i64>,
        #[serde(default)]
        timezone: String,
    },
    /// `days` empty means every day.
    Daily {
        times: Vec<ClockTime>,
        #[serde(default)]
        days: Vec<Day>,
        #[serde(default)]
        timezone: String,
    },
    Monthly {
        day: u8,
        time: ClockTime,
        #[serde(default)]
        timezone: String,
    },
    /// Five fields: minute hour day-of-month month weekday.
    Cron {
        expr: String,
        #[serde(default)]
        timezone: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

fn fail<T>(message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError(message.into()))
}

/// The computer's IANA zone, or UTC when it cannot be read.
pub fn local_timezone() -> Tz {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| name.parse().ok())
        .unwrap_or(Tz::UTC)
}

fn find_timezone(name: &str) -> Option<Tz> {
    name.parse::<Tz>().ok().or_else(|| {
        chrono_tz::TZ_VARIANTS
            .iter()
            .copied()
            .find(|zone| zone.name().eq_ignore_ascii_case(name))
    })
}

fn timezone_of(name: &str) -> Result<Tz, ParseError> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(local_timezone());
    }
    find_timezone(name).ok_or_else(|| {
        ParseError(format!(
            "“{name}” is not a time zone; use an IANA name such as Europe/London or UTC"
        ))
    })
}

fn parse_cron(expr: &str) -> Result<Cron, ParseError> {
    let expr = expr.split_whitespace().collect::<Vec<_>>().join(" ");
    if expr.split(' ').count() != 5 {
        return fail("A cron expression has five fields: minute hour day-of-month month weekday");
    }
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .build()
        .parse(&expr)
        .map_err(|error| ParseError(format!("That cron expression is not valid: {error}")))
}

fn utc_from_ms(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// Resolves a wall-clock time: skipped times move to the first minute after the gap,
/// repeated times take their first occurrence.
fn resolve_local(zone: Tz, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    match zone.from_local_datetime(&naive) {
        LocalResult::Single(at) => Some(at.with_timezone(&Utc)),
        LocalResult::Ambiguous(first, _) => Some(first.with_timezone(&Utc)),
        LocalResult::None => (1..=2 * i64::from(MINUTES_PER_DAY)).find_map(|minutes| {
            let later = naive.checked_add_signed(TimeDelta::minutes(minutes))?;
            zone.from_local_datetime(&later)
                .earliest()
                .map(|at| at.with_timezone(&Utc))
        }),
    }
}

fn first_after(
    zone: Tz,
    after: DateTime<Utc>,
    dates: impl Iterator<Item = NaiveDate>,
    slots: impl Fn(NaiveDate) -> Vec<NaiveDateTime>,
) -> Option<DateTime<Utc>> {
    dates
        .flat_map(slots)
        .filter_map(|naive| resolve_local(zone, naive))
        .find(|at| *at > after)
}

fn dates_from(start: NaiveDate, count: u64) -> impl Iterator<Item = NaiveDate> {
    (0..count).filter_map(move |offset| start.checked_add_days(Days::new(offset)))
}

fn allows(days: &[Day], date: NaiveDate) -> bool {
    days.is_empty() || days.contains(&Day::from_weekday(date.weekday()))
}

fn window_slots(window: &Window, every_minutes: u32, date: NaiveDate) -> Vec<NaiveDateTime> {
    if !allows(&window.days, date) || every_minutes == 0 {
        return Vec::new();
    }
    let (start, end) = (window.start.minutes(), window.end.minutes());
    let length = if end > start {
        end - start
    } else {
        end + MINUTES_PER_DAY - start
    };
    let first = date.and_time(window.start.naive());
    (0..)
        .map(|k: u32| k * every_minutes)
        .take_while(|offset| *offset < length || (*offset == length && length < MINUTES_PER_DAY))
        .map(|offset| first + TimeDelta::minutes(offset.into()))
        .collect()
}

fn monthly_date(year: i32, month: u32, day: u8) -> Option<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let last = first.checked_add_months(Months::new(1))?.pred_opt()?;
    NaiveDate::from_ymd_opt(year, month, u32::from(day).min(last.day()))
}

impl Schedule {
    pub fn timezone(&self) -> &str {
        match self {
            Schedule::Once { timezone, .. }
            | Schedule::Interval { timezone, .. }
            | Schedule::Daily { timezone, .. }
            | Schedule::Monthly { timezone, .. }
            | Schedule::Cron { timezone, .. } => timezone,
        }
    }

    /// The zone the schedule runs in: its `timezone`, or the computer's zone when that is empty.
    pub fn zone(&self) -> Result<Tz, ParseError> {
        timezone_of(self.timezone())
    }

    pub fn validate(&self) -> Result<(), ParseError> {
        self.zone()?;
        match self {
            Schedule::Once { at, .. } => {
                if utc_from_ms(*at).is_none() {
                    return fail("That date is out of range");
                }
            }
            Schedule::Interval {
                every_minutes,
                window,
                anchor_at,
                ..
            } => {
                if *every_minutes < MIN_INTERVAL_MINUTES {
                    return fail(format!(
                        "Routines can repeat at most every {MIN_INTERVAL_MINUTES} minutes"
                    ));
                }
                if *every_minutes > MAX_INTERVAL_MINUTES {
                    return fail("Routines repeat at least once a year");
                }
                if window.is_some() && *every_minutes > MINUTES_PER_DAY {
                    return fail("An interval with hours of the day repeats within a day");
                }
                if anchor_at.is_some_and(|at| utc_from_ms(at).is_none()) {
                    return fail("The interval's start is out of range");
                }
            }
            Schedule::Daily { times, .. } => {
                if times.is_empty() {
                    return fail("Choose at least one time of day");
                }
                if times.len() > MAX_TIMES_PER_DAY {
                    return fail(format!("Choose at most {MAX_TIMES_PER_DAY} times a day"));
                }
            }
            Schedule::Monthly { day, .. } => {
                if !(1..=31).contains(day) {
                    return fail("Choose a day of the month from 1 to 31");
                }
            }
            Schedule::Cron { expr, .. } => {
                parse_cron(expr)?;
            }
        }
        Ok(())
    }

    /// The first run strictly after `after`, or `None` when there is none (or the schedule is invalid).
    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.validate().ok()?;
        let zone = self.zone().ok()?;
        let start = after.with_timezone(&zone).date_naive().pred_opt()?;
        match self {
            Schedule::Once { at, .. } => utc_from_ms(*at).filter(|at| *at > after),
            Schedule::Interval {
                every_minutes,
                window,
                anchor_at,
                ..
            } => {
                if let Some(window) = window {
                    return first_after(zone, after, dates_from(start, 10), |date| {
                        window_slots(window, *every_minutes, date)
                    });
                }
                match anchor_at {
                    None if *every_minutes < MINUTES_PER_DAY => {
                        let whole_day = Window {
                            start: ClockTime { hour: 0, minute: 0 },
                            end: ClockTime { hour: 0, minute: 0 },
                            days: Vec::new(),
                        };
                        first_after(zone, after, dates_from(start, 3), |date| {
                            window_slots(&whole_day, *every_minutes, date)
                        })
                    }
                    anchor => anchored_next(zone, *every_minutes, anchor.unwrap_or(0), after),
                }
            }
            Schedule::Daily { times, days, .. } => {
                let mut times = times.clone();
                times.sort();
                times.dedup();
                first_after(zone, after, dates_from(start, 10), |date| {
                    if allows(days, date) {
                        times
                            .iter()
                            .map(|time| date.and_time(time.naive()))
                            .collect()
                    } else {
                        Vec::new()
                    }
                })
            }
            Schedule::Monthly { day, time, .. } => {
                let months = (0..4).filter_map(|offset| {
                    let month = start.with_day(1)?.checked_add_months(Months::new(offset))?;
                    monthly_date(month.year(), month.month(), *day)
                });
                first_after(
                    zone,
                    after,
                    months,
                    |date| vec![date.and_time(time.naive())],
                )
            }
            Schedule::Cron { expr, .. } => {
                let cron = parse_cron(expr).ok()?;
                cron.find_next_occurrence(&after.with_timezone(&zone), false)
                    .ok()
                    .map(|at| at.with_timezone(&Utc))
            }
        }
    }

    pub fn next_after_ms(&self, after_ms: i64) -> Option<i64> {
        self.next_after(utc_from_ms(after_ms)?)
            .map(|at| at.timestamp_millis())
    }

    /// Up to `count` runs after `after`, for previews.
    pub fn next_runs(&self, after: DateTime<Utc>, count: usize) -> Vec<DateTime<Utc>> {
        let mut runs = Vec::with_capacity(count);
        let mut cursor = after;
        while runs.len() < count {
            let Some(next) = self.next_after(cursor) else {
                break;
            };
            runs.push(next);
            cursor = next;
        }
        runs
    }

    /// A short English description, such as "Every weekday at 08:00".
    pub fn describe(&self) -> String {
        let text = match self {
            Schedule::Once { at, .. } => match (utc_from_ms(*at), self.zone()) {
                (Some(at), Ok(zone)) => {
                    format!(
                        "Once on {}",
                        at.with_timezone(&zone).format("%a %-d %b %Y at %H:%M")
                    )
                }
                _ => "Once".to_owned(),
            },
            Schedule::Interval {
                every_minutes,
                window,
                anchor_at,
                ..
            } => {
                let mut text = format!("Every {}", span_text(*every_minutes));
                if let Some(window) = window {
                    text.push_str(&format!(" from {} to {}", window.start, window.end));
                    if !window.days.is_empty() {
                        text.push_str(&format!(" on {}", days_text(&window.days)));
                    }
                } else if let (Some(at), true, Ok(zone)) = (
                    anchor_at.and_then(utc_from_ms),
                    every_minutes % MINUTES_PER_DAY == 0,
                    self.zone(),
                ) {
                    let local = at.with_timezone(&zone);
                    text.push_str(&format!(" at {}", local.format("%H:%M")));
                    if every_minutes % MINUTES_PER_WEEK == 0 {
                        text.push_str(&format!(
                            " on {}",
                            Day::from_weekday(local.weekday()).plural()
                        ));
                    }
                }
                text
            }
            Schedule::Daily { times, days, .. } => {
                let mut times = times.clone();
                times.sort();
                times.dedup();
                let when = join_and(times.iter().map(ToString::to_string).collect());
                if days.is_empty() || all_days(days) {
                    format!("Every day at {when}")
                } else {
                    let days = days_text(days);
                    format!("{}{} at {when}", days[..1].to_uppercase(), &days[1..])
                }
            }
            Schedule::Monthly { day, time, .. } => {
                if *day >= 31 {
                    format!("On the last day of every month at {time}")
                } else {
                    format!("On the {} of every month at {time}", ordinal(*day))
                }
            }
            Schedule::Cron { expr, .. } => format!("Cron {}", expr.trim()),
        };
        match self.timezone().trim() {
            "" => text,
            zone => format!("{text} ({zone})"),
        }
    }

    /// Reads plain English such as "every weekday at 8", "every 2 hours 9-17",
    /// "1st of the month at 9am" or "tomorrow at 3pm", relative to now in the computer's zone.
    pub fn parse_natural(text: &str) -> Result<Schedule, ParseError> {
        Schedule::parse_natural_at(text, Utc::now(), None)
    }

    /// `parse_natural` relative to `now`. `timezone` is the zone for wall-clock times and dates
    /// (`None`: the computer's own); a zone named at the end of the text wins.
    pub fn parse_natural_at(
        text: &str,
        now: DateTime<Utc>,
        timezone: Option<&str>,
    ) -> Result<Schedule, ParseError> {
        natural::parse(text, now, timezone.unwrap_or(""))
    }

    /// Converts a schedule as Dusk stored it (or a schedule text the routine kept) into a
    /// `Schedule`. `None` for kinds with no equivalent, such as Dusk's usage-limit resets.
    pub fn from_legacy(value: &Value) -> Option<Schedule> {
        if value.get("kind").is_some() {
            let schedule: Schedule = serde_json::from_value(value.clone()).ok()?;
            return schedule.validate().is_ok().then_some(schedule);
        }
        if let Some(text) = value.as_str().or_else(|| value.get("suggested")?.as_str()) {
            return Schedule::parse_natural(text).ok();
        }
        let number = |key: &str| {
            let field = value.get(key)?;
            field.as_i64().or_else(|| field.as_f64().map(|n| n as i64))
        };
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::trim);
        let days = || -> Vec<Day> {
            let days: BTreeSet<Day> = value
                .get("weekdays")
                .and_then(Value::as_array)
                .map(|days| {
                    days.iter()
                        .filter_map(Value::as_i64)
                        .filter_map(Day::from_sunday_zero)
                        .collect()
                })
                .unwrap_or_default();
            if days.len() == 7 {
                Vec::new()
            } else {
                days.into_iter().collect()
            }
        };
        let schedule = match value.get("type").and_then(Value::as_str)? {
            "once" => Schedule::Once {
                at: number("at")?,
                timezone: String::new(),
            },
            "daily" => Schedule::Daily {
                times: vec![text("time")?.parse().ok()?],
                days: days(),
                timezone: String::new(),
            },
            "cron" => Schedule::Cron {
                expr: text("expression")?.to_owned(),
                timezone: text("timeZone").unwrap_or_default().to_owned(),
            },
            "interval" => {
                let every_minutes = u32::try_from(number("everyMinutes")?).ok()?;
                let days = days();
                let window = value.get("window").and_then(|window| {
                    Some(Window {
                        start: window.get("start")?.as_str()?.parse().ok()?,
                        end: window.get("end")?.as_str()?.parse().ok()?,
                        days: days.clone(),
                    })
                });
                let window = window.or_else(|| {
                    (!days.is_empty()).then_some(Window {
                        start: ClockTime { hour: 0, minute: 0 },
                        end: ClockTime { hour: 0, minute: 0 },
                        days,
                    })
                });
                Schedule::Interval {
                    every_minutes,
                    anchor_at: if window.is_some() {
                        None
                    } else {
                        number("anchorAt")
                    },
                    window,
                    timezone: String::new(),
                }
            }
            _ => return None,
        };
        schedule.validate().is_ok().then_some(schedule)
    }
}

fn anchored_next(
    zone: Tz,
    every_minutes: u32,
    anchor_ms: i64,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let anchor = utc_from_ms(anchor_ms)?;
    if anchor > after {
        return Some(anchor);
    }
    if every_minutes.is_multiple_of(MINUTES_PER_DAY) {
        let step = i64::from(every_minutes / MINUTES_PER_DAY);
        let local = anchor.with_timezone(&zone).naive_local();
        let elapsed = (after.with_timezone(&zone).date_naive() - local.date()).num_days();
        let first = (elapsed / step - 1).max(0);
        return (first..first + 4)
            .filter_map(|k| {
                let date = local
                    .date()
                    .checked_add_days(Days::new(u64::try_from(k * step).ok()?))?;
                resolve_local(zone, date.and_time(local.time()))
            })
            .find(|at| *at > after);
    }
    let step = i64::from(every_minutes) * 60_000;
    let elapsed = after.timestamp_millis() - anchor_ms;
    utc_from_ms(anchor_ms + (elapsed / step + 1) * step)
}

fn all_days(days: &[Day]) -> bool {
    Day::ALL.iter().all(|day| days.contains(day))
}

fn days_text(days: &[Day]) -> String {
    let set: BTreeSet<Day> = days.iter().copied().collect();
    if set.len() == 7 {
        return "every day".into();
    }
    if set == BTreeSet::from(Day::WEEKDAYS) {
        return "weekdays".into();
    }
    if set == BTreeSet::from(Day::WEEKEND) {
        return "weekends".into();
    }
    join_and(set.into_iter().map(|day| day.plural().to_owned()).collect())
}

fn join_and(mut parts: Vec<String>) -> String {
    match parts.len() {
        0 => String::new(),
        1 => parts.remove(0),
        _ => {
            let last = parts.pop().unwrap_or_default();
            format!("{} and {last}", parts.join(", "))
        }
    }
}

fn span_text(minutes: u32) -> String {
    let (count, unit) = if minutes.is_multiple_of(MINUTES_PER_WEEK) {
        (minutes / MINUTES_PER_WEEK, "week")
    } else if minutes.is_multiple_of(MINUTES_PER_DAY) {
        (minutes / MINUTES_PER_DAY, "day")
    } else if minutes.is_multiple_of(60) {
        (minutes / 60, "hour")
    } else {
        (minutes, "minute")
    };
    if count == 1 {
        unit.to_owned()
    } else {
        format!("{count} {unit}s")
    }
}

fn ordinal(day: u8) -> String {
    let suffix = match (day % 10, day % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{day}{suffix}")
}

mod natural {
    use super::*;

    #[derive(Clone, Copy)]
    struct TimeWord {
        time: ClockTime,
        meridiem: bool,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Period {
        Morning,
        Afternoon,
        Evening,
        Night,
    }

    impl Period {
        fn named(word: &str) -> Option<Period> {
            Some(match word {
                "morning" | "mornings" => Period::Morning,
                "afternoon" | "afternoons" => Period::Afternoon,
                "evening" | "evenings" => Period::Evening,
                "night" | "nights" | "tonight" => Period::Night,
                _ => return None,
            })
        }

        /// The time to use when only the period is named.
        fn usual(self) -> ClockTime {
            let hour = match self {
                Period::Morning => 9,
                Period::Afternoon => 15,
                Period::Evening => 18,
                Period::Night => 21,
            };
            ClockTime { hour, minute: 0 }
        }

        /// A time said without am or pm: 7 in the evening is 19:00.
        fn place(self, time: ClockTime) -> ClockTime {
            let hour = match (self, time.hour) {
                (Period::Afternoon | Period::Evening, 1..=11) | (Period::Night, 6..=11) => time.hour + 12,
                (Period::Night | Period::Morning, 12) => 0,
                (_, hour) => hour,
            };
            ClockTime { hour, ..time }
        }
    }

    /// A time of day as it was said.
    struct Said {
        time: ClockTime,
        /// The period that sets this time; none when the words give the exact hour.
        period: Option<Period>,
        bare: Option<ClockTime>,
        /// Only the period was named, so a time that follows takes this one's place.
        usual: bool,
        after_midnight: bool,
    }

    enum Step {
        Days(BTreeSet<Day>),
        /// A position in `Parts::times`.
        Time(usize),
    }

    #[derive(Default)]
    struct Parts {
        recurring: bool,
        every: Option<u32>,
        daily: bool,
        weekly: bool,
        monthly: bool,
        days: BTreeSet<Day>,
        plural_days: bool,
        times: Vec<Said>,
        /// Days and times in the order they were said.
        steps: Vec<Step>,
        /// The period that the next times belong to.
        period: Option<Period>,
        window: Option<(ClockTime, ClockTime)>,
        month_day: Option<u8>,
        date: Option<NaiveDate>,
        relative: Option<u32>,
        next_day: bool,
    }

    impl Parts {
        fn add_days(&mut self, days: &[Day]) {
            self.days.extend(days);
            self.steps.push(Step::Days(days.iter().copied().collect()));
        }

        fn add_time(&mut self, time: ClockTime, bare: bool) -> Result<(), ParseError> {
            if self.times.last().is_some_and(|said| said.usual) {
                self.times.pop();
                if self.times.last().is_some_and(|said| said.usual) {
                    return fail("Give a time for each part of the day, like “every morning at 8 and every evening at 6”.");
                }
            }
            let placed = self.period.filter(|_| bare).map_or(time, |period| period.place(time));
            self.steps.push(Step::Time(self.times.len()));
            self.times.push(Said {
                time: placed,
                period: self.period,
                bare: bare.then_some(time),
                usual: false,
                after_midnight: self.period == Some(Period::Night) && placed.hour < 6,
            });
            Ok(())
        }

        /// The period of the times that follow, or its usual time when none does.
        fn open_period(&mut self, period: Period, usual: ClockTime) {
            self.period = Some(period);
            self.steps.push(Step::Time(self.times.len()));
            self.times.push(Said { time: usual, period: Some(period), bare: None, usual: true, after_midnight: false });
        }

        /// Gives the period to the last time and to earlier ones that lead up to it, as in "at 7 and 8 in the evening".
        fn close_period(&mut self, period: Period) {
            let mut following: Option<ClockTime> = None;
            for said in self.times.iter_mut().rev() {
                let leads_up = following.is_none_or(|next| said.period.is_none() && said.bare.is_some_and(|time| time < next));
                if !leads_up {
                    break;
                }
                let spoken = said.bare.unwrap_or(said.time);
                if said.bare.is_some() {
                    said.time = period.place(spoken);
                }
                said.period = Some(period);
                following = Some(spoken);
            }
        }

        fn set_month_day(&mut self, day: u8) -> Result<(), ParseError> {
            if self.month_day.replace(day).is_some_and(|earlier| earlier != day) {
                return fail("Give one day of the month, and make a separate routine for each other day.");
            }
            Ok(())
        }

        /// Whether different days were given different times, which one schedule can't hold.
        fn times_differ_by_day(&self) -> bool {
            let mut days: Vec<BTreeSet<Day>> = Vec::new();
            let mut times: Vec<BTreeSet<ClockTime>> = Vec::new();
            let mut after_days = None;
            for step in &self.steps {
                match step {
                    Step::Days(more) if after_days == Some(true) => days.last_mut().into_iter().for_each(|run| run.extend(more)),
                    Step::Days(more) => days.push(more.clone()),
                    Step::Time(at) => {
                        let time = self.times.get(*at).map(|said| said.time);
                        if after_days != Some(false) {
                            times.push(BTreeSet::new());
                        }
                        times.last_mut().into_iter().for_each(|run| run.extend(time));
                    }
                }
                after_days = Some(matches!(step, Step::Days(_)));
            }
            days.windows(2).any(|pair| pair[0] != pair[1]) && times.windows(2).any(|pair| pair[0] != pair[1])
        }

        /// Moves days on to the next one when the night that was named goes on after midnight.
        fn finish_nights(&mut self) -> Result<(), ParseError> {
            if self.days.is_empty() || !self.times.iter().any(|said| said.after_midnight) {
                return Ok(());
            }
            if !self.times.iter().all(|said| said.after_midnight) {
                return fail("A time after midnight is on the next day. Make a separate routine for it.");
            }
            self.days = self.days.iter().map(|day| Day::ALL[(*day as usize + 1) % 7]).collect();
            Ok(())
        }
    }

    /// Whether "and" joins the words at `index` to what came before, as in "at 8 and every evening".
    fn joined(tokens: &[String], index: usize) -> bool {
        tokens[..index].iter().rev().map(String::as_str).find(|word| !["every", "each", "in", "the", "on"].contains(word)) == Some("and")
    }

    const EXAMPLES: &str =
        "Try “every weekday at 8”, “every 2 hours 9-17”, “1st of the month at 9am” or “tomorrow at 3pm”.";

    const FILLERS: [&str; 20] = [
        "around", "about", "sharp", "exactly", "local", "time", "my", "at", "on", "the", "of", "and", "a", "an", "run", "once", "please", "it", "o'clock",
        "oclock",
    ];

    pub(super) fn parse(
        text: &str,
        now: DateTime<Utc>,
        timezone: &str,
    ) -> Result<Schedule, ParseError> {
        let original = text.trim().trim_end_matches(['.', '!']).trim();
        if original.is_empty() {
            return fail(format!("Write when the routine should run. {EXAMPLES}"));
        }
        let mut words: Vec<&str> = original.split_whitespace().collect();
        let mut timezone = timezone.trim().to_owned();
        if let [.., city, last] = words.as_slice() {
            if let Some(zone) = city_zone(city).filter(|_| last.eq_ignore_ascii_case("time")) {
                timezone = zone.name().to_owned();
                words.truncate(words.len() - 2);
            }
        }
        if let Some(zone) = words.last().and_then(|last| named_zone(last)) {
            words.pop();
            if words
                .last()
                .is_some_and(|word| word.eq_ignore_ascii_case("in"))
            {
                words.pop();
            }
            timezone = zone.name().to_owned();
        } else if let Some(last) = words.last().filter(|last| {
            last.contains('/') && last.starts_with(|c: char| c.is_ascii_alphabetic())
        }) {
            timezone_of(last)?;
        }
        let zone = timezone_of(&timezone)?;

        let cron_text = match words.first() {
            Some(first) if first.trim_end_matches(':').eq_ignore_ascii_case("cron") => {
                Some(&words[1..])
            }
            _ if looks_like_cron(&words) => Some(&words[..]),
            _ => None,
        };
        if let Some(fields) = cron_text {
            let expr = fields.join(" ");
            parse_cron(&expr)?;
            let schedule = Schedule::Cron { expr, timezone };
            if schedule.next_after(now).is_none() {
                return fail("That cron expression never runs");
            }
            return Ok(schedule);
        }

        let normalized = words
            .join(" ")
            .to_lowercase()
            .replace("a.m.", "am")
            .replace("p.m.", "pm")
            .replace("a.m", "am")
            .replace("p.m", "pm")
            .replace(['–', '—'], "-")
            .replace([',', ';', '&', '+'], " and ")
            .replace(" - ", " to ");
        let tokens: Vec<String> = normalized.split_whitespace().map(str::to_owned).collect();
        let mentions_month = tokens.iter().any(|t| t.starts_with("month"));
        let today = now.with_timezone(&zone).date_naive();
        let parts = read(&tokens, today, mentions_month)?;
        assemble(parts, now, zone, today, timezone)
    }

    /// The zone of a place such as "Sydney".
    fn city_zone(word: &str) -> Option<Tz> {
        chrono_tz::TZ_VARIANTS.iter().copied().find(|zone| zone.name().rsplit_once('/').is_some_and(|(_, city)| city.eq_ignore_ascii_case(word)))
    }

    fn named_zone(word: &str) -> Option<Tz> {
        let word = word.trim_matches(['(', ')']);
        if ["aest", "aedt"].contains(&word.to_lowercase().as_str()) {
            return Some(Tz::Australia__Sydney);
        }
        let has_shape =
            word.contains('/') || ["utc", "gmt"].contains(&word.to_lowercase().as_str());
        has_shape.then(|| find_timezone(word)).flatten()
    }

    fn looks_like_cron(words: &[&str]) -> bool {
        words.len() == 5
            && words.iter().any(|word| word.contains('*'))
            && words.iter().all(|word| {
                word.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "*/,-?#".contains(c))
            })
    }

    fn read(
        tokens: &[String],
        today: NaiveDate,
        mentions_month: bool,
    ) -> Result<Parts, ParseError> {
        let mut parts = Parts::default();
        let token = |index: usize| tokens.get(index).map(String::as_str);
        let mut i = 0;
        while i < tokens.len() {
            let word = tokens[i].as_str();
            match word {
                "every" | "each" => {
                    parts.recurring = true;
                    if let Some((minutes, used)) = span_at(tokens, i + 1) {
                        set_every(&mut parts, minutes)?;
                        i += 1 + used;
                        continue;
                    }
                }
                "hourly" => {
                    parts.recurring = true;
                    set_every(&mut parts, 60)?;
                }
                "daily" | "everyday" | "day" | "days" => {
                    if matches!(word, "day" | "days") && mentions_month {
                        if let Some(day) = token(i + 1).and_then(month_day) {
                            parts.set_month_day(day)?;
                            i += 2;
                            continue;
                        }
                    }
                    parts.recurring |= word != "days";
                    parts.daily = true;
                    parts.steps.push(Step::Days(Day::ALL.into()));
                }
                "weekly" | "week" | "weeks" => {
                    parts.recurring = true;
                    parts.weekly = true;
                }
                "monthly" | "month" | "months" => {
                    parts.recurring = true;
                    parts.monthly = true;
                }
                "hour" | "minute" | "min" => {
                    if !parts.recurring {
                        return fail(format!("Say how often, like “every {word}”. {EXAMPLES}"));
                    }
                    set_every(&mut parts, if word == "hour" { 60 } else { 1 })?;
                }
                "fortnightly" => {
                    parts.recurring = true;
                    set_every(&mut parts, 2 * MINUTES_PER_WEEK)?;
                }
                "business" | "working" if matches!(token(i + 1), Some("day" | "days")) => {
                    parts.recurring = true;
                    parts.add_days(&Day::WEEKDAYS);
                    i += 1;
                }
                "weekday" | "weekdays" => {
                    parts.recurring = true;
                    parts.add_days(&Day::WEEKDAYS);
                }
                "weekend" | "weekends" => {
                    parts.recurring = true;
                    parts.add_days(&Day::WEEKEND);
                }
                "today" | "tonight" => {
                    set_date(&mut parts, today)?;
                    if word == "tonight" {
                        name_period(&mut parts, Period::Night, ClockTime { hour: 20, minute: 0 }, tokens, i);
                    }
                }
                "tomorrow" => set_date(&mut parts, today.succ_opt().unwrap_or(today))?,
                "next" | "this" => {
                    let Some(day) = token(i + 1).and_then(weekday) else {
                        return fail(format!(
                            "Name a day after “{word}”, like “next Monday at 9”."
                        ));
                    };
                    parts.add_days(&[day.0]);
                    parts.next_day = true;
                    i += 2;
                    continue;
                }
                "in" if token(i + 1) == Some("the") && token(i + 2).and_then(Period::named).is_some() => {
                    if let Some(period) = token(i + 2).and_then(Period::named) {
                        if parts.times.is_empty() || joined(tokens, i) {
                            parts.open_period(period, period.usual());
                        } else {
                            parts.close_period(period);
                        }
                    }
                    i += 3;
                    continue;
                }
                "in" => {
                    let Some((minutes, used)) = span_at(tokens, i + 1) else {
                        return fail(format!(
                            "Say how long from now, like “in 2 hours”. {EXAMPLES}"
                        ));
                    };
                    if parts.relative.replace(minutes).is_some() {
                        return fail("Give one “in …” time.");
                    }
                    i += 1 + used;
                    continue;
                }
                "from" | "between" => {
                    let (window, used) =
                        range_at(tokens, i + 1, word == "between").ok_or_else(|| {
                            ParseError(format!("Give hours after “{word}”, like “from 9 to 17”."))
                        })?;
                    set_window(&mut parts, window)?;
                    i += 1 + used;
                    continue;
                }
                "noon" | "midday" => parts.add_time(ClockTime { hour: 12, minute: 0 }, false)?,
                "midnight" => parts.add_time(ClockTime { hour: 0, minute: 0 }, false)?,
                "last" | "first" => {
                    parts.set_month_day(if word == "last" { 31 } else { 1 })?;
                    if token(i + 1) == Some("day") {
                        i += 1;
                    }
                }
                _ if FILLERS.contains(&word) => {}
                _ => {
                    if let Some(period) = Period::named(word) {
                        name_period(&mut parts, period, period.usual(), tokens, i);
                    } else if let Some(date) = iso_date(word) {
                        set_date(&mut parts, date)?;
                    } else if let Some((date, time)) = word.split_once('t').and_then(|(date, time)| Some((iso_date(date)?, clock_word(time)?))) {
                        set_date(&mut parts, date)?;
                        parts.add_time(time.time, false)?;
                    } else if let Some((date, used)) = day_then_month(tokens, i, today) {
                        set_date(&mut parts, date)?;
                        i += used;
                        continue;
                    } else if let Some(month) = month_name(word) {
                        let Some(day) = token(i + 1).and_then(month_day) else {
                            return fail(format!(
                                "Give the day after “{word}”, like “December 24”."
                            ));
                        };
                        let year = token(i + 2).and_then(year);
                        let date = date_in(year, month, day, today).ok_or_else(|| ParseError(format!("{word} has no day {day}")))?;
                        set_date(&mut parts, date)?;
                        i += 2 + usize::from(year.is_some());
                        continue;
                    } else if let Some((day, plural)) = weekday(word) {
                        parts.plural_days |= plural;
                        if let (
                            Some("to" | "through" | "thru" | "until" | "till"),
                            Some((last, _)),
                        ) = (token(i + 1), token(i + 2).and_then(weekday))
                        {
                            parts.add_days(&day_range(day, last));
                            parts.plural_days = true;
                            i += 3;
                            continue;
                        }
                        parts.add_days(&[day]);
                    } else if let Some((first, last)) = word
                        .split_once('-')
                        .and_then(|(a, b)| Some((weekday(a)?.0, weekday(b)?.0)))
                    {
                        parts.add_days(&day_range(first, last));
                        parts.plural_days = true;
                    } else if let Some(day) = ordinal_day(word) {
                        parts.set_month_day(day)?;
                    } else if let Some((window, used)) = range_at(tokens, i, false) {
                        set_window(&mut parts, window)?;
                        i += used;
                        continue;
                    } else if let Some((time, used)) = time_at(tokens, i) {
                        parts.add_time(time.time, !time.meridiem)?;
                        i += used;
                        continue;
                    } else if let Some((minutes, used)) = span_at(tokens, i) {
                        if !parts.recurring {
                            return fail(format!(
                                "Say “every” or “in” before “{word}”. {EXAMPLES}"
                            ));
                        }
                        set_every(&mut parts, minutes)?;
                        i += used;
                        continue;
                    } else {
                        return fail(format!("I did not understand “{word}”. {EXAMPLES}"));
                    }
                }
            }
            i += 1;
        }
        if parts.times_differ_by_day() {
            return fail("Different days at different times need a separate routine each, like “every Monday at 9”.");
        }
        parts.finish_nights()?;
        Ok(parts)
    }

    /// A period said before its times, as in "every evening at 6", or after one, as in "at 6 every evening".
    fn name_period(parts: &mut Parts, period: Period, usual: ClockTime, tokens: &[String], at: usize) {
        let last = parts.times.last().map(|said| said.period);
        if joined(tokens, at) || last.is_none() {
            parts.open_period(period, usual);
        } else if last == Some(None) {
            parts.close_period(period);
            let names_a_night = period == Period::Night && (tokens[at] == "tonight" || at.checked_sub(1).is_some_and(|before| names_a_day(&tokens[before])));
            if let Some(said) = parts.times.last_mut() {
                said.after_midnight = names_a_night && said.time.hour < 6;
            }
        } else if last != Some(Some(period)) {
            parts.open_period(period, usual);
        }
    }

    fn names_a_day(word: &str) -> bool {
        weekday(word).is_some() || ["today", "tomorrow", "weekday", "weekend"].contains(&word)
    }

    fn year(word: &str) -> Option<i32> {
        word.parse().ok().filter(|year| word.len() == 4 && (2000..2100).contains(year))
    }

    /// The date in its `year`, or the next time it comes around.
    fn date_in(year: Option<i32>, month: u32, day: u8, today: NaiveDate) -> Option<NaiveDate> {
        let on = |year: i32| NaiveDate::from_ymd_opt(year, month, day.into());
        match year {
            Some(year) => on(year),
            None => on(today.year()).filter(|date| *date >= today).or_else(|| on(today.year() + 1)),
        }
    }

    /// A date written "2 January", "2nd of January" or "2 January 2027".
    fn day_then_month(tokens: &[String], start: usize, today: NaiveDate) -> Option<(NaiveDate, usize)> {
        let day = month_day(tokens.get(start)?)?;
        let of = usize::from(tokens.get(start + 1)? == "of");
        let month = month_name(tokens.get(start + 1 + of)?)?;
        let year = tokens.get(start + 2 + of).and_then(|word| year(word));
        Some((date_in(year, month, day, today)?, 2 + of + usize::from(year.is_some())))
    }

    fn set_every(parts: &mut Parts, minutes: u32) -> Result<(), ParseError> {
        if parts.every.replace(minutes).is_some() {
            return fail("Give one interval, like “every 2 hours”.");
        }
        Ok(())
    }

    fn set_date(parts: &mut Parts, date: NaiveDate) -> Result<(), ParseError> {
        if parts.date.replace(date).is_some() {
            return fail("Give one date.");
        }
        Ok(())
    }

    fn set_window(parts: &mut Parts, window: (ClockTime, ClockTime)) -> Result<(), ParseError> {
        if parts.window.replace(window).is_some() {
            return fail("Give one range of hours, like “9-17”.");
        }
        Ok(())
    }

    fn day_range(first: Day, last: Day) -> Vec<Day> {
        let start = first as usize;
        let length = (last as usize + 7 - start) % 7 + 1;
        (0..length).map(|k| Day::ALL[(start + k) % 7]).collect()
    }

    fn weekday(word: &str) -> Option<(Day, bool)> {
        let day = match word {
            "mon" | "monday" | "mondays" => Day::Mon,
            "tue" | "tues" | "tuesday" | "tuesdays" => Day::Tue,
            "wed" | "weds" | "wednesday" | "wednesdays" => Day::Wed,
            "thu" | "thur" | "thurs" | "thursday" | "thursdays" => Day::Thu,
            "fri" | "friday" | "fridays" => Day::Fri,
            "sat" | "saturday" | "saturdays" => Day::Sat,
            "sun" | "sunday" | "sundays" => Day::Sun,
            _ => return None,
        };
        Some((day, word.ends_with("days")))
    }

    fn month_name(word: &str) -> Option<u32> {
        const NAMES: [&str; 12] = [
            "january",
            "february",
            "march",
            "april",
            "may",
            "june",
            "july",
            "august",
            "september",
            "october",
            "november",
            "december",
        ];
        NAMES
            .iter()
            .position(|name| {
                *name == word || (word.len() == 3 && name.starts_with(word) && word != "may")
            })
            .or((word == "sept").then_some(8))
            .map(|index| index as u32 + 1)
    }

    fn iso_date(word: &str) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(word, "%Y-%m-%d").ok()
    }

    fn ordinal_day(word: &str) -> Option<u8> {
        let digits = word
            .strip_suffix("st")
            .or_else(|| word.strip_suffix("nd"))
            .or_else(|| word.strip_suffix("rd"))
            .or_else(|| word.strip_suffix("th"))?;
        digits.parse().ok().filter(|day| (1..=31).contains(day))
    }

    fn month_day(word: &str) -> Option<u8> {
        ordinal_day(word).or_else(|| word.parse().ok().filter(|day| (1..=31).contains(day)))
    }

    fn count(word: &str) -> Option<u32> {
        const WORDS: [&str; 12] = [
            "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
            "eleven", "twelve",
        ];
        match word {
            "a" | "an" => Some(1),
            "other" => Some(2),
            _ => word
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .or_else(|| WORDS.iter().position(|w| *w == word).map(|i| i as u32 + 1)),
        }
    }

    fn unit(word: &str) -> Option<u32> {
        match word {
            "m" | "min" | "mins" | "minute" | "minutes" => Some(1),
            "h" | "hr" | "hrs" | "hour" | "hours" => Some(60),
            "d" | "day" | "days" => Some(MINUTES_PER_DAY),
            "w" | "week" | "weeks" => Some(MINUTES_PER_WEEK),
            _ => None,
        }
    }

    /// A length of time at `tokens[start..]`: "2 hours", "an hour", "90min", "half an hour".
    fn span_at(tokens: &[String], start: usize) -> Option<(u32, usize)> {
        let first = tokens.get(start)?.as_str();
        if first == "half" {
            let skip = usize::from(matches!(
                tokens.get(start + 1).map(String::as_str),
                Some("a" | "an")
            ));
            return (tokens.get(start + 1 + skip)?.as_str() == "hour").then_some((30, 2 + skip));
        }
        if let Some(split) = first
            .find(|c: char| !c.is_ascii_digit())
            .filter(|at| *at > 0)
        {
            let (number, rest) = first.split_at(split);
            return Some((number.parse::<u32>().ok()?.checked_mul(unit(rest)?)?, 1));
        }
        let number = count(first)?;
        Some((number.checked_mul(unit(tokens.get(start + 1)?)?)?, 2))
    }

    fn clock_word(word: &str) -> Option<TimeWord> {
        let (body, meridiem) = if let Some(body) = word.strip_suffix("am") {
            (body, Some(false))
        } else if let Some(body) = word.strip_suffix("pm") {
            (body, Some(true))
        } else if let Some(body) = word.strip_suffix('h') {
            (body, None)
        } else {
            (word, None)
        };
        let (hour, minute) = match body.split_once([':', '.']) {
            Some((hour, minute)) if minute.len() == 2 => (hour, minute),
            Some(_) => return None,
            None if body.len() == 4 && meridiem.is_none() => body.split_at(2),
            None => (body, "0"),
        };
        if hour.is_empty() || hour.len() > 2 || !hour.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (mut hour, minute): (u8, u8) = (hour.parse().ok()?, minute.parse().ok()?);
        if let Some(pm) = meridiem {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12 + if pm { 12 } else { 0 };
        }
        Some(TimeWord {
            time: ClockTime::new(hour, minute)?,
            meridiem: meridiem.is_some(),
        })
    }

    fn time_at(tokens: &[String], start: usize) -> Option<(TimeWord, usize)> {
        let word = tokens.get(start)?.as_str();
        if let Some(next @ ("am" | "pm")) = tokens.get(start + 1).map(String::as_str) {
            return Some((clock_word(&format!("{word}{next}"))?, 2));
        }
        Some((clock_word(word)?, 1))
    }

    fn range_at(
        tokens: &[String],
        start: usize,
        and_joins: bool,
    ) -> Option<((ClockTime, ClockTime), usize)> {
        let word = tokens.get(start)?.as_str();
        if let Some((a, b)) = word.split_once('-') {
            return Some((window_of(clock_word(a)?, clock_word(b)?), 1));
        }
        let (first, used) = time_at(tokens, start)?;
        match tokens.get(start + used).map(String::as_str) {
            Some("to" | "until" | "till" | "-") => {
                let (last, more) = time_at(tokens, start + used + 1)?;
                Some((window_of(first, last), used + 1 + more))
            }
            Some("and") if and_joins => {
                let (last, more) = time_at(tokens, start + used + 1)?;
                Some((window_of(first, last), used + 1 + more))
            }
            _ => None,
        }
    }

    fn window_of(start: TimeWord, end: TimeWord) -> (ClockTime, ClockTime) {
        let mut last = end.time;
        if !start.meridiem
            && !end.meridiem
            && last <= start.time
            && last.hour < 12
            && last.minute == 0
            && start.time.hour < 12
        {
            last.hour += 12;
        }
        (start.time, last)
    }

    fn assemble(
        parts: Parts,
        now: DateTime<Utc>,
        zone: Tz,
        today: NaiveDate,
        timezone: String,
    ) -> Result<Schedule, ParseError> {
        let one_time = |parts: &Parts| -> Result<ClockTime, ParseError> {
            match parts.times.as_slice() {
                [] => Ok(DEFAULT_TIME),
                [said] => Ok(said.time),
                _ => fail("Give one time for this schedule."),
            }
        };
        let no_window = |parts: &Parts| match parts.window {
            Some(_) => fail("A range of hours needs an interval, like “every hour 9-17”."),
            None => Ok(()),
        };
        let recurring = parts.recurring
            || parts.plural_days
            || parts.every.is_some()
            || parts.monthly
            || parts.month_day.is_some();

        if let Some(minutes) = parts.relative {
            if recurring
                || parts.date.is_some()
                || !parts.times.is_empty()
                || !parts.days.is_empty()
            {
                return fail("“in …” sets a single run; leave out other times and days.");
            }
            let at = now + TimeDelta::minutes(minutes.into());
            return Ok(Schedule::Once {
                at: at.timestamp_millis(),
                timezone,
            });
        }

        let single_day = !recurring && parts.days.len() == 1;
        if parts.date.is_some() || parts.next_day || single_day {
            if recurring && !parts.next_day {
                return fail("Choose either a date or a repeating schedule.");
            }
            no_window(&parts)?;
            let time = one_time(&parts)?;
            let date = match (parts.date, parts.days.iter().next()) {
                (Some(date), None) => date,
                (None, Some(day)) => next_weekday(
                    today,
                    *day,
                    parts.next_day && today.weekday() == day.weekday(),
                ),
                _ => return fail("Give either a date or a day, not both."),
            };
            let on = |date: NaiveDate| resolve_local(zone, date.and_time(time.naive())).ok_or_else(|| ParseError("That time does not exist".into()));
            let mut at = on(date)?;
            let next_morning = parts.date.is_some() && parts.times.iter().any(|said| said.after_midnight);
            if next_morning && (date != today || at <= now) {
                at = on(date + Days::new(1))?;
            }
            if at <= now {
                return fail("That time has already passed.");
            }
            return Ok(Schedule::Once {
                at: at.timestamp_millis(),
                timezone,
            });
        }

        let days: Vec<Day> = parts.days.iter().copied().collect();
        if let Some(every) = parts.every {
            if every < MIN_INTERVAL_MINUTES {
                return fail(format!(
                    "Routines can repeat at most every {MIN_INTERVAL_MINUTES} minutes."
                ));
            }
            if parts.monthly || parts.month_day.is_some() {
                return fail("Choose either an interval or a day of the month.");
            }
            if every % MINUTES_PER_DAY == 0 {
                no_window(&parts)?;
                let time = one_time(&parts)?;
                if every == MINUTES_PER_DAY && days.is_empty() {
                    return Ok(Schedule::Daily {
                        times: vec![time],
                        days,
                        timezone,
                    });
                }
                if days.len() > 1 {
                    return fail(
                        "Choose one day for a schedule that repeats every few days or weeks.",
                    );
                }
                let weekday = days.first().copied();
                if every == MINUTES_PER_WEEK {
                    let day = weekday.unwrap_or(Day::from_weekday(today.weekday()));
                    return Ok(Schedule::Daily {
                        times: vec![time],
                        days: vec![day],
                        timezone,
                    });
                }
                let anchor = first_slot(zone, now, today, weekday, time)?;
                return Ok(Schedule::Interval {
                    every_minutes: every,
                    window: None,
                    anchor_at: Some(anchor),
                    timezone,
                });
            }
            if !parts.times.is_empty() {
                return fail("Use a range of hours with an interval, like “every 2 hours 9-17”.");
            }
            if every > MINUTES_PER_DAY {
                if !days.is_empty() || parts.window.is_some() {
                    return fail("Intervals longer than a day cannot be limited to days or hours.");
                }
                let anchor = now.timestamp_millis() + i64::from(every) * 60_000;
                return Ok(Schedule::Interval {
                    every_minutes: every,
                    window: None,
                    anchor_at: Some(anchor),
                    timezone,
                });
            }
            let midnight = ClockTime { hour: 0, minute: 0 };
            let window = match parts.window {
                Some((start, end)) => Some(Window { start, end, days }),
                None if !days.is_empty() => Some(Window {
                    start: midnight,
                    end: midnight,
                    days,
                }),
                None => None,
            };
            return Ok(Schedule::Interval {
                every_minutes: every,
                window,
                anchor_at: None,
                timezone,
            });
        }

        if parts.monthly || parts.month_day.is_some() {
            no_window(&parts)?;
            if !days.is_empty() {
                return fail("Choose either days of the week or a day of the month.");
            }
            let time = one_time(&parts)?;
            return Ok(Schedule::Monthly {
                day: parts.month_day.unwrap_or(1),
                time,
                timezone,
            });
        }

        if parts.daily
            || parts.weekly
            || !days.is_empty()
            || !parts.times.is_empty()
        {
            no_window(&parts)?;
            let mut times: Vec<ClockTime> = parts.times.iter().map(|said| said.time).collect();
            if times.is_empty() {
                times.push(DEFAULT_TIME);
            }
            times.sort();
            times.dedup();
            let days = if parts.weekly && days.is_empty() {
                vec![Day::from_weekday(today.weekday())]
            } else if parts.weekly && days.len() > 1 {
                return fail(
                    "Choose one day for a weekly schedule, or say “every Monday and Friday”.",
                );
            } else {
                days
            };
            return Ok(Schedule::Daily {
                times,
                days,
                timezone,
            });
        }
        fail(format!("I could not tell when to run. {EXAMPLES}"))
    }

    fn next_weekday(today: NaiveDate, day: Day, skip_today: bool) -> NaiveDate {
        let ahead =
            (day.weekday().num_days_from_monday() + 7 - today.weekday().num_days_from_monday()) % 7;
        let ahead = if ahead == 0 && skip_today { 7 } else { ahead };
        today + Days::new(ahead.into())
    }

    fn first_slot(
        zone: Tz,
        now: DateTime<Utc>,
        today: NaiveDate,
        day: Option<Day>,
        time: ClockTime,
    ) -> Result<i64, ParseError> {
        dates_from(today, 15)
            .filter(|date| day.is_none_or(|day| date.weekday() == day.weekday()))
            .filter_map(|date| resolve_local(zone, date.and_time(time.naive())))
            .find(|at| *at > now)
            .map(|at| at.timestamp_millis())
            .ok_or_else(|| ParseError("Could not find the first run".into()))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    #[default]
    Running,
    Ok,
    Failed,
    NeedsApproval,
    Skipped,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Ok => "ok",
            RunStatus::Failed => "failed",
            RunStatus::NeedsApproval => "needs_approval",
            RunStatus::Skipped => "skipped",
        }
    }

    fn from_text(text: &str) -> Result<RunStatus> {
        serde_json::from_value(Value::String(text.to_owned())).context("Read stored run status")
    }
}

/// One run of a routine. Times are milliseconds since the Unix epoch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    pub started_at: i64,
    #[serde(default)]
    pub finished_at: Option<i64>,
    pub status: RunStatus,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub chat_message_id: Option<String>,
    /// How many outside events started it; 0 for a run on schedule or by hand.
    #[serde(default)]
    pub event_count: u32,
}

pub(crate) const UPGRADE_TO_V4: &str = "
ALTER TABLE routines ADD COLUMN enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE routines ADD COLUMN schedule_v2 TEXT;
ALTER TABLE routines ADD COLUMN next_run_at INTEGER;
ALTER TABLE routines ADD COLUMN last_run_at INTEGER;
ALTER TABLE routines ADD COLUMN consecutive_failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE routines ADD COLUMN paused_reason TEXT;
ALTER TABLE routines ADD COLUMN chat_id TEXT;
ALTER TABLE routines ADD COLUMN autonomy_override TEXT;
CREATE INDEX routines_id ON routines(id);
CREATE INDEX routines_next_run ON routines(enabled, next_run_at);
CREATE TABLE routine_runs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    routine_id TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    chat_message_id TEXT
);
CREATE INDEX routine_runs_routine ON routine_runs(routine_id, seq);
";

/// Fills `schedule_v2` of routines stored before v4 from their legacy schedule.
pub(crate) fn upgrade_legacy_schedules(transaction: &Transaction<'_>) -> Result<()> {
    let legacy: Vec<(i64, String)> = transaction
        .prepare("SELECT position, schedule FROM routines WHERE schedule_v2 IS NULL")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (position, schedule) in legacy {
        let value: Value = serde_json::from_str(&schedule).unwrap_or(Value::Null);
        if let Some(schedule) = Schedule::from_legacy(&value) {
            transaction.execute(
                "UPDATE routines SET schedule_v2 = ?1 WHERE position = ?2",
                params![serde_json::to_string(&schedule)?, position],
            )?;
        }
    }
    Ok(())
}

const ROUTINE_COLUMNS: &str = "id, name, prompt, bot_id, schedule, was_enabled, created_here,
    enabled, schedule_v2, next_run_at, last_run_at, consecutive_failures, paused_reason, chat_id,
    autonomy_override, triggers";

fn read_routine(row: &Row<'_>) -> Result<Routine> {
    let schedule: String = row.get(4)?;
    let schedule_v2: Option<String> = row.get(8)?;
    let failures: i64 = row.get(11)?;
    let autonomy: Option<String> = row.get(14)?;
    Ok(Routine {
        id: row.get(0)?,
        name: row.get(1)?,
        prompt: row.get(2)?,
        bot_id: row.get(3)?,
        schedule: serde_json::from_str(&schedule).context("Read stored routine schedule")?,
        was_enabled: row.get(5)?,
        created_here: row.get(6)?,
        enabled: row.get(7)?,
        schedule_v2: schedule_v2
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .context("Read stored routine schedule")?,
        next_run_at: row.get(9)?,
        last_run_at: row.get(10)?,
        consecutive_failures: u32::try_from(failures).unwrap_or_default(),
        paused_reason: row.get(12)?,
        chat_id: row.get(13)?,
        autonomy_override: autonomy
            .map(|text| serde_json::from_value::<Autonomy>(Value::String(text)))
            .transpose()
            .context("Read stored routine autonomy")?,
        triggers: serde_json::from_str(&row.get::<_, String>(15)?).context("Read stored routine triggers")?,
    })
}

pub(crate) fn read_routines(connection: &Connection) -> Result<Vec<Routine>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {ROUTINE_COLUMNS} FROM routines ORDER BY position"
    ))?;
    let mut rows = statement.query([])?;
    let mut routines = Vec::new();
    while let Some(row) = rows.next()? {
        routines.push(read_routine(row)?);
    }
    Ok(routines)
}

fn get_routine(connection: &Connection, id: &str) -> Result<Option<Routine>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {ROUTINE_COLUMNS} FROM routines WHERE id = ?1 ORDER BY position LIMIT 1"
    ))?;
    let mut rows = statement.query([id])?;
    rows.next()?.map(read_routine).transpose()
}

fn insert_routine(connection: &Connection, position: i64, routine: &Routine) -> Result<()> {
    let autonomy = routine
        .autonomy_override
        .map(|autonomy| {
            serde_json::to_value(autonomy)
                .map(|value| value.as_str().unwrap_or_default().to_owned())
        })
        .transpose()?;
    connection
        .execute(
            &format!(
                "INSERT INTO routines (position, {ROUTINE_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
            ),
            params![
                position,
                routine.id,
                routine.name,
                routine.prompt,
                routine.bot_id,
                serde_json::to_string(&routine.schedule)?,
                routine.was_enabled,
                routine.created_here,
                routine.enabled,
                routine
                    .schedule_v2
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                routine.next_run_at,
                routine.last_run_at,
                i64::from(routine.consecutive_failures),
                routine.paused_reason,
                routine.chat_id,
                autonomy,
                serde_json::to_string(&routine.triggers)?,
            ],
        )
        .with_context(|| format!("Save routine {}", routine.id))?;
    Ok(())
}

/// The routine to store when `incoming` replaces `stored`. Run state (last run, failures, a
/// pending next run) belongs to the store; turning a routine on or changing its schedule
/// computes a fresh next run, and turning it on clears an automatic pause.
fn merge_routine(stored: Option<&Routine>, incoming: &Routine, now_ms: i64) -> Routine {
    let mut routine = incoming.clone();
    let mut fresh_next = routine.next_run_at.is_none();
    if let Some(stored) = stored {
        routine.last_run_at = stored.last_run_at;
        routine.consecutive_failures = stored.consecutive_failures;
        let unchanged =
            stored.enabled == routine.enabled && stored.schedule_v2 == routine.schedule_v2;
        if unchanged {
            routine.next_run_at = stored.next_run_at;
            routine.paused_reason.clone_from(&stored.paused_reason);
        }
        fresh_next = !unchanged;
        if routine.enabled && !stored.enabled {
            routine.consecutive_failures = 0;
        }
    }
    if routine.enabled {
        routine.paused_reason = None;
        if fresh_next {
            routine.next_run_at = routine
                .schedule_v2
                .as_ref()
                .and_then(|schedule| schedule.next_after_ms(now_ms));
        }
    } else {
        routine.next_run_at = None;
    }
    routine
}

/// Writes a whole workspace's routines, keeping each one's run state (see `merge_routine`) and
/// dropping runs of routines that are gone.
pub(crate) fn write_routines(transaction: &Transaction<'_>, routines: &[Routine]) -> Result<()> {
    let now = crate::memory::now_ms();
    let stored: HashMap<String, Routine> = read_routines(transaction)?
        .into_iter()
        .map(|routine| (routine.id.clone(), routine))
        .collect();
    transaction.execute("DELETE FROM routines", [])?;
    for (position, routine) in routines.iter().enumerate() {
        let merged = merge_routine(stored.get(&routine.id), routine, now);
        insert_routine(transaction, position as i64, &merged)?;
        crate::triggers::follow_change(transaction, stored.get(&routine.id), &merged, now)?;
    }
    crate::triggers::forget_removed(transaction)?;
    transaction.execute(
        "DELETE FROM routine_runs WHERE routine_id NOT IN (SELECT id FROM routines)",
        [],
    )?;
    Ok(())
}

fn read_run(row: &Row<'_>) -> Result<RoutineRun> {
    let status: String = row.get(5)?;
    Ok(RoutineRun {
        id: row.get(0)?,
        routine_id: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        status: RunStatus::from_text(&status)?,
        summary: row.get(4)?,
        chat_message_id: row.get(6)?,
        event_count: row.get(7)?,
    })
}

const RUN_COLUMNS: &str =
    "id, routine_id, started_at, finished_at, summary, status, chat_message_id, event_count";

fn get_run(connection: &Connection, id: &str) -> Result<Option<RoutineRun>> {
    connection
        .query_row(
            &format!("SELECT {RUN_COLUMNS} FROM routine_runs WHERE id = ?1"),
            [id],
            |row| Ok(read_run(row)),
        )
        .optional()?
        .transpose()
}

/// Records a run as `running` and sets the routine's `last_run_at`.
pub(crate) fn insert_run(transaction: &Transaction<'_>, routine_id: &str, started_at: i64, event_count: u32) -> Result<RoutineRun> {
    let run = RoutineRun {
        id: Uuid::new_v4().to_string(),
        routine_id: routine_id.to_owned(),
        started_at,
        event_count,
        ..RoutineRun::default()
    };
    transaction.execute(
        "UPDATE routines SET last_run_at = ?1 WHERE id = ?2",
        params![started_at, routine_id],
    )?;
    transaction.execute(
        "INSERT INTO routine_runs (id, routine_id, started_at, finished_at, summary, status, chat_message_id, event_count)
         VALUES (?1, ?2, ?3, NULL, '', ?4, NULL, ?5)",
        params![run.id, run.routine_id, run.started_at, run.status.as_str(), run.event_count],
    )?;
    transaction.execute(
        "DELETE FROM routine_runs WHERE routine_id = ?1 AND seq NOT IN
           (SELECT seq FROM routine_runs WHERE routine_id = ?1 ORDER BY seq DESC LIMIT ?2)",
        params![routine_id, RUNS_KEPT_PER_ROUTINE as i64],
    )?;
    Ok(run)
}

impl Store {
    /// Routines in their list order.
    pub fn routines_list(&self) -> Result<Vec<Routine>> {
        let connection = self.lock()?;
        read_routines(&connection)
    }

    pub fn routine_get(&self, id: &str) -> Result<Option<Routine>> {
        let connection = self.lock()?;
        get_routine(&connection, id)
    }

    /// Inserts a routine at the end or replaces it in place, and returns it as stored. An empty
    /// `id` gets a new one. Run state is kept from the stored routine; turning it on or changing
    /// its schedule sets `next_run_at` to the next run from now.
    pub fn routine_upsert(&self, routine: &Routine) -> Result<Routine> {
        self.routine_upsert_at(routine, crate::memory::now_ms())
    }

    pub fn routine_upsert_at(&self, routine: &Routine, now_ms: i64) -> Result<Routine> {
        ensure!(!routine.name.trim().is_empty(), "A routine needs a name");
        if let Some(schedule) = &routine.schedule_v2 {
            schedule.validate()?;
        }
        routine.triggers.validate()?;
        let mut routine = routine.clone();
        if routine.id.trim().is_empty() {
            routine.id = Uuid::new_v4().to_string();
        }
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let stored = get_routine(&transaction, &routine.id)?;
        let position: i64 = transaction
            .query_row(
                "SELECT position FROM routines WHERE id = ?1 ORDER BY position LIMIT 1",
                [&routine.id],
                |row| row.get(0),
            )
            .optional()?
            .map_or_else(
                || {
                    transaction.query_row(
                        "SELECT COALESCE(MAX(position) + 1, 0) FROM routines",
                        [],
                        |row| row.get(0),
                    )
                },
                Ok,
            )?;
        let merged = merge_routine(stored.as_ref(), &routine, now_ms);
        transaction.execute("DELETE FROM routines WHERE id = ?1", [&routine.id])?;
        insert_routine(&transaction, position, &merged)?;
        crate::triggers::follow_change(&transaction, stored.as_ref(), &merged, now_ms)?;
        transaction.commit()?;
        Ok(merged)
    }

    /// Deletes a routine and its runs. Returns whether it existed.
    pub fn routine_delete(&self, id: &str) -> Result<bool> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let existed = transaction.execute("DELETE FROM routines WHERE id = ?1", [id])? > 0;
        transaction.execute("DELETE FROM routine_runs WHERE routine_id = ?1", [id])?;
        crate::triggers::forget_removed(&transaction)?;
        transaction.commit()?;
        Ok(existed)
    }

    /// Turned-on routines whose next run is at or before `now_ms`, earliest first.
    pub fn routines_due(&self, now_ms: i64) -> Result<Vec<Routine>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(&format!(
            "SELECT {ROUTINE_COLUMNS} FROM routines
             WHERE enabled = 1 AND schedule_v2 IS NOT NULL AND next_run_at IS NOT NULL
               AND next_run_at <= ?1
             ORDER BY next_run_at, position"
        ))?;
        let mut rows = statement.query([now_ms])?;
        let mut routines = Vec::new();
        while let Some(row) = rows.next()? {
            routines.push(read_routine(row)?);
        }
        Ok(routines)
    }

    /// The earliest `next_run_at` of a turned-on routine: when the scheduler should wake next.
    pub fn routines_next_wake(&self) -> Result<Option<i64>> {
        Ok(self.lock()?.query_row(
            "SELECT MIN(next_run_at) FROM routines WHERE enabled = 1 AND schedule_v2 IS NOT NULL",
            [],
            |row| row.get(0),
        )?)
    }

    /// Records a run as `running`, sets the routine's `last_run_at` and moves its `next_run_at`
    /// to the first slot after `started_at` (so runs missed while the app was closed run once).
    /// Keeps the newest `RUNS_KEPT_PER_ROUTINE` runs of the routine.
    pub fn run_start(&self, routine_id: &str, started_at: i64) -> Result<RoutineRun> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let Some(routine) = get_routine(&transaction, routine_id)? else {
            bail!("There is no routine {routine_id}");
        };
        let next = if routine.enabled {
            routine
                .schedule_v2
                .as_ref()
                .and_then(|schedule| schedule.next_after_ms(started_at))
        } else {
            None
        };
        transaction.execute("UPDATE routines SET next_run_at = ?1 WHERE id = ?2", params![next, routine_id])?;
        let run = insert_run(&transaction, routine_id, started_at, 0)?;
        transaction.commit()?;
        Ok(run)
    }

    /// Finishes a run. `ok` and `needs_approval` reset the routine's failure count, `failed`
    /// adds one and pauses the routine at `FAILURES_BEFORE_PAUSE`; `skipped` leaves it alone.
    pub fn run_finish(
        &self,
        run_id: &str,
        status: RunStatus,
        summary: &str,
        chat_message_id: Option<&str>,
        finished_at: i64,
    ) -> Result<RoutineRun> {
        ensure!(
            status != RunStatus::Running,
            "A finished run needs a final status"
        );
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let Some(run) = get_run(&transaction, run_id)? else {
            bail!("There is no routine run {run_id}");
        };
        transaction.execute(
            "UPDATE routine_runs SET finished_at = ?1, status = ?2, summary = ?3, chat_message_id = ?4
             WHERE id = ?5",
            params![finished_at, status.as_str(), summary, chat_message_id, run_id],
        )?;
        match status {
            RunStatus::Ok | RunStatus::NeedsApproval => {
                transaction.execute(
                    "UPDATE routines SET consecutive_failures = 0 WHERE id = ?1",
                    [&run.routine_id],
                )?;
            }
            RunStatus::Failed => {
                transaction.execute(
                    "UPDATE routines SET consecutive_failures = consecutive_failures + 1 WHERE id = ?1",
                    [&run.routine_id],
                )?;
                transaction.execute(
                    "UPDATE routines SET enabled = 0, next_run_at = NULL, paused_reason = ?1
                     WHERE id = ?2 AND enabled = 1 AND consecutive_failures >= ?3",
                    params![AUTO_PAUSE_REASON, run.routine_id, FAILURES_BEFORE_PAUSE],
                )?;
            }
            RunStatus::Skipped | RunStatus::Running => {}
        }
        if status != RunStatus::NeedsApproval {
            crate::triggers::forget_contents(&transaction, run_id)?;
        }
        let finished = get_run(&transaction, run_id)?.context("The finished run vanished")?;
        transaction.commit()?;
        Ok(finished)
    }

    /// Marks runs still `running` or waiting for an approval (the app closed during them) as failed,
    /// without counting them towards an automatic pause. Returns how many there were.
    pub fn runs_close_interrupted(&self, finished_at: i64, summary: &str) -> Result<usize> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        crate::triggers::retry_interrupted(&transaction)?;
        let closed = transaction.execute(
            "UPDATE routine_runs SET status = 'failed', finished_at = ?1, summary = ?2
             WHERE status IN ('running', 'needs_approval')",
            params![finished_at, summary],
        )?;
        transaction.commit()?;
        Ok(closed)
    }

    /// A routine's newest runs first.
    pub fn runs_list(&self, routine_id: &str, limit: usize) -> Result<Vec<RoutineRun>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM routine_runs WHERE routine_id = ?1 ORDER BY seq DESC LIMIT ?2"
        ))?;
        let mut rows = statement.query(params![
            routine_id,
            i64::try_from(limit).unwrap_or(i64::MAX)
        ])?;
        let mut runs = Vec::new();
        while let Some(row) = rows.next()? {
            runs.push(read_run(row)?);
        }
        Ok(runs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn ms(text: &str) -> i64 {
        utc(text).timestamp_millis()
    }

    fn time(text: &str) -> ClockTime {
        text.parse().unwrap()
    }

    fn runs(schedule: &Schedule, after: &str, count: usize) -> Vec<String> {
        schedule
            .next_runs(utc(after), count)
            .iter()
            .map(|at| at.format("%Y-%m-%dT%H:%MZ").to_string())
            .collect()
    }

    fn daily(times: &[&str], days: Vec<Day>, zone: &str) -> Schedule {
        Schedule::Daily {
            times: times.iter().map(|t| time(t)).collect(),
            days,
            timezone: zone.into(),
        }
    }

    #[test]
    fn clock_times_read_and_write_hh_mm_only() {
        assert_eq!(time("8:05"), ClockTime { hour: 8, minute: 5 });
        assert_eq!(time("23:59").to_string(), "23:59");
        for bad in ["24:00", "9:5", "12:60", "noon", "9", "", "1:234", "-1:00"] {
            assert!(bad.parse::<ClockTime>().is_err(), "{bad}");
        }
        assert_eq!(serde_json::to_value(time("07:30")).unwrap(), json!("07:30"));
        assert!(serde_json::from_value::<ClockTime>(json!("7h")).is_err());
    }

    #[test]
    fn schedules_use_the_wire_shape_with_kind_tags() {
        let value = json!({
            "kind": "interval", "every_minutes": 120,
            "window": { "start": "09:00", "end": "17:00", "days": ["mon", "fri"] },
            "timezone": "Europe/London",
        });
        let schedule: Schedule = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            schedule,
            Schedule::Interval {
                every_minutes: 120,
                window: Some(Window {
                    start: time("09:00"),
                    end: time("17:00"),
                    days: vec![Day::Mon, Day::Fri]
                }),
                anchor_at: None,
                timezone: "Europe/London".into(),
            }
        );
        assert_eq!(serde_json::to_value(&schedule).unwrap(), value);
        let minimal: Schedule =
            serde_json::from_value(json!({ "kind": "cron", "expr": "0 9 * * *" })).unwrap();
        assert_eq!(minimal.timezone(), "");
        let monthly: Schedule =
            serde_json::from_value(json!({ "kind": "monthly", "day": 1, "time": "09:00" }))
                .unwrap();
        assert_eq!(
            monthly,
            Schedule::Monthly {
                day: 1,
                time: time("09:00"),
                timezone: String::new()
            }
        );
        assert!(serde_json::from_value::<Schedule>(json!({ "kind": "yearly" })).is_err());
    }

    #[test]
    fn daily_runs_on_its_days_in_its_zone() {
        let schedule = daily(&["17:00", "08:00"], Day::WEEKDAYS.to_vec(), "Europe/London");
        assert_eq!(
            runs(&schedule, "2026-12-18T09:00:00Z", 4),
            [
                "2026-12-18T17:00Z",
                "2026-12-21T08:00Z",
                "2026-12-21T17:00Z",
                "2026-12-22T08:00Z"
            ]
        );
        let summer = daily(&["08:00"], Vec::new(), "Europe/London");
        assert_eq!(
            runs(&summer, "2026-07-01T07:00:00Z", 1),
            ["2026-07-02T07:00Z"]
        );
        let exact = daily(&["08:00"], Vec::new(), "UTC");
        assert_eq!(
            runs(&exact, "2026-07-01T08:00:00Z", 1),
            ["2026-07-02T08:00Z"]
        );
    }

    #[test]
    fn new_york_skipped_times_run_after_the_jump_and_repeated_times_run_once() {
        let spring = daily(&["02:30"], Vec::new(), "America/New_York");
        assert_eq!(
            runs(&spring, "2026-03-06T12:00:00Z", 3),
            [
                "2026-03-07T07:30Z",
                "2026-03-08T07:00Z",
                "2026-03-09T06:30Z"
            ]
        );
        let fall = daily(&["01:30"], Vec::new(), "America/New_York");
        assert_eq!(
            runs(&fall, "2026-10-31T12:00:00Z", 2),
            ["2026-11-01T05:30Z", "2026-11-02T06:30Z"]
        );
        assert_eq!(
            runs(&fall, "2026-11-01T05:30:00Z", 1),
            ["2026-11-02T06:30Z"]
        );
        let both = daily(&["02:30", "03:00"], Vec::new(), "America/New_York");
        assert_eq!(
            runs(&both, "2026-03-08T06:00:00Z", 2),
            ["2026-03-08T07:00Z", "2026-03-09T06:30Z"]
        );
    }

    #[test]
    fn sydney_daylight_saving_is_handled_both_ways() {
        let schedule = daily(&["02:30"], Vec::new(), "Australia/Sydney");
        assert_eq!(
            runs(&schedule, "2026-04-03T12:00:00Z", 3),
            [
                "2026-04-03T15:30Z",
                "2026-04-04T15:30Z",
                "2026-04-05T16:30Z"
            ]
        );
        assert_eq!(
            runs(&schedule, "2026-10-02T12:00:00Z", 3),
            [
                "2026-10-02T16:30Z",
                "2026-10-03T16:00Z",
                "2026-10-04T15:30Z"
            ]
        );
        let interval = Schedule::Interval {
            every_minutes: 30,
            window: Some(Window {
                start: time("01:00"),
                end: time("04:00"),
                days: vec![Day::Sun],
            }),
            anchor_at: None,
            timezone: "Australia/Sydney".into(),
        };
        assert_eq!(
            runs(&interval, "2026-10-03T12:00:00Z", 6),
            [
                "2026-10-03T15:00Z",
                "2026-10-03T15:30Z",
                "2026-10-03T16:00Z",
                "2026-10-03T16:30Z",
                "2026-10-03T17:00Z",
                "2026-10-10T14:00Z",
            ]
        );
        let cron = Schedule::Cron {
            expr: "30 2 * * *".into(),
            timezone: "Australia/Sydney".into(),
        };
        assert_eq!(
            runs(&cron, "2026-10-02T12:00:00Z", 2),
            runs(&schedule, "2026-10-02T12:00:00Z", 2)
        );
        assert_eq!(
            runs(&cron, "2026-04-03T12:00:00Z", 3),
            runs(&schedule, "2026-04-03T12:00:00Z", 3)
        );
    }

    #[test]
    fn cron_follows_the_same_daylight_saving_rules_in_new_york() {
        let cron = Schedule::Cron {
            expr: "30 2 * * *".into(),
            timezone: "America/New_York".into(),
        };
        assert_eq!(
            runs(&cron, "2026-03-06T12:00:00Z", 3),
            [
                "2026-03-07T07:30Z",
                "2026-03-08T07:00Z",
                "2026-03-09T06:30Z"
            ]
        );
        let fall = Schedule::Cron {
            expr: "30 1 * * *".into(),
            timezone: "America/New_York".into(),
        };
        assert_eq!(
            runs(&fall, "2026-10-31T12:00:00Z", 2),
            ["2026-11-01T05:30Z", "2026-11-02T06:30Z"]
        );
        let weekdays = Schedule::Cron {
            expr: "0 9 * * 1-5".into(),
            timezone: "America/New_York".into(),
        };
        assert_eq!(
            runs(&weekdays, "2026-12-18T15:00:00Z", 1),
            ["2026-12-21T14:00Z"]
        );
        for bad in [
            "0 9 * *",
            "0 0 9 * * *",
            "61 * * * *",
            "nonsense here at all ok",
        ] {
            assert!(
                Schedule::Cron {
                    expr: bad.into(),
                    timezone: String::new()
                }
                .validate()
                .is_err(),
                "{bad}"
            );
        }
        let never = Schedule::Cron {
            expr: "0 0 30 2 *".into(),
            timezone: "UTC".into(),
        };
        assert!(never.next_after(utc("2026-01-01T00:00:00Z")).is_none());
    }

    #[test]
    fn intervals_follow_windows_midnight_or_an_anchor() {
        let plain = Schedule::Interval {
            every_minutes: 90,
            window: None,
            anchor_at: None,
            timezone: "UTC".into(),
        };
        assert_eq!(
            runs(&plain, "2026-12-15T22:00:00Z", 3),
            [
                "2026-12-15T22:30Z",
                "2026-12-16T00:00Z",
                "2026-12-16T01:30Z"
            ]
        );
        let overnight = Schedule::Interval {
            every_minutes: 120,
            window: Some(Window {
                start: time("22:00"),
                end: time("02:00"),
                days: vec![Day::Fri],
            }),
            anchor_at: None,
            timezone: "UTC".into(),
        };
        assert_eq!(
            runs(&overnight, "2026-12-18T12:00:00Z", 4),
            [
                "2026-12-18T22:00Z",
                "2026-12-19T00:00Z",
                "2026-12-19T02:00Z",
                "2026-12-25T22:00Z"
            ]
        );
        let elapsed = Schedule::Interval {
            every_minutes: 420,
            window: None,
            anchor_at: Some(ms("2026-03-07T00:00:00Z")),
            timezone: "America/New_York".into(),
        };
        assert_eq!(
            runs(&elapsed, "2026-03-07T20:00:00Z", 2),
            ["2026-03-07T21:00Z", "2026-03-08T04:00Z"]
        );
        assert_eq!(
            runs(&elapsed, "2026-03-01T00:00:00Z", 1),
            ["2026-03-07T00:00Z"]
        );
        let every_two_days = Schedule::Interval {
            every_minutes: 2 * MINUTES_PER_DAY,
            window: None,
            anchor_at: Some(ms("2026-03-05T14:00:00Z")),
            timezone: "America/New_York".into(),
        };
        assert_eq!(
            runs(&every_two_days, "2026-03-05T15:00:00Z", 3),
            [
                "2026-03-07T14:00Z",
                "2026-03-09T13:00Z",
                "2026-03-11T13:00Z"
            ]
        );
        for every_minutes in [0, 4] {
            let too_often = Schedule::Interval {
                every_minutes,
                window: None,
                anchor_at: None,
                timezone: String::new(),
            };
            assert!(too_often.validate().is_err());
            assert!(too_often.next_after(Utc::now()).is_none());
        }
    }

    #[test]
    fn monthly_days_past_the_end_run_on_the_last_day() {
        let last = Schedule::Monthly {
            day: 31,
            time: time("18:00"),
            timezone: "UTC".into(),
        };
        assert_eq!(
            runs(&last, "2027-01-31T19:00:00Z", 3),
            [
                "2027-02-28T18:00Z",
                "2027-03-31T18:00Z",
                "2027-04-30T18:00Z"
            ]
        );
        let first = Schedule::Monthly {
            day: 1,
            time: time("09:00"),
            timezone: "Australia/Sydney".into(),
        };
        assert_eq!(
            runs(&first, "2026-12-15T00:00:00Z", 2),
            ["2026-12-31T22:00Z", "2027-01-31T22:00Z"]
        );
        assert!(Schedule::Monthly {
            day: 0,
            time: time("09:00"),
            timezone: String::new()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn once_runs_only_before_its_time() {
        let once = Schedule::Once {
            at: ms("2026-12-16T15:00:00Z"),
            timezone: String::new(),
        };
        assert_eq!(
            runs(&once, "2026-12-15T00:00:00Z", 3),
            ["2026-12-16T15:00Z"]
        );
        assert!(once.next_after(utc("2026-12-16T15:00:00Z")).is_none());
        assert_eq!(
            once.next_after_ms(ms("2026-12-15T00:00:00Z")),
            Some(ms("2026-12-16T15:00:00Z"))
        );
    }

    #[test]
    fn a_bad_time_zone_is_an_error_not_a_guess() {
        let schedule = daily(&["08:00"], Vec::new(), "Mars/Olympus");
        assert!(schedule.validate().unwrap_err().0.contains("Mars/Olympus"));
        assert!(schedule.next_after(Utc::now()).is_none());
        assert!(daily(&["08:00"], Vec::new(), "").validate().is_ok());
    }

    const NOW: &str = "2026-12-15T10:00:00Z";

    fn parse(text: &str) -> Schedule {
        Schedule::parse_natural_at(text, utc(NOW), Some("UTC"))
            .unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    fn parse_error(text: &str) -> String {
        match Schedule::parse_natural_at(text, utc(NOW), Some("UTC")) {
            Ok(schedule) => panic!("{text} parsed as {schedule:?}"),
            Err(error) => error.0,
        }
    }

    fn utc_daily(times: &[&str], days: &[Day]) -> Schedule {
        daily(times, days.to_vec(), "UTC")
    }

    #[test]
    fn natural_daily_and_weekly_phrasings() {
        let weekdays_at_8 = utc_daily(&["08:00"], &Day::WEEKDAYS);
        for text in [
            "every weekday at 8",
            "Every weekday at 8am",
            "weekdays at 8:00",
            "every weekday 8 a.m.",
            "at 08:00 on weekdays",
            "mon-fri at 8",
            "Monday to Friday at 8am.",
            "every monday through friday at 0800",
        ] {
            assert_eq!(parse(text), weekdays_at_8, "{text}");
        }
        assert_eq!(parse("every day at 9:30pm"), utc_daily(&["21:30"], &[]));
        assert_eq!(parse("daily at noon"), utc_daily(&["12:00"], &[]));
        assert_eq!(
            parse("every day at 8 and 17:30"),
            utc_daily(&["08:00", "17:30"], &[])
        );
        assert_eq!(
            parse("at 9am and 5pm every day"),
            utc_daily(&["09:00", "17:00"], &[])
        );
        assert_eq!(parse("every morning"), utc_daily(&["09:00"], &[]));
        assert_eq!(parse("every evening at 7pm"), utc_daily(&["19:00"], &[]));
        assert_eq!(parse("every day"), utc_daily(&["09:00"], &[]));
        assert_eq!(parse("at 3pm"), utc_daily(&["15:00"], &[]));
        assert_eq!(
            parse("every weekend at 10"),
            utc_daily(&["10:00"], &Day::WEEKEND)
        );
        assert_eq!(parse("mondays at 9am"), utc_daily(&["09:00"], &[Day::Mon]));
        assert_eq!(
            parse("every Mon, Wed and Fri at 18:00"),
            utc_daily(&["18:00"], &[Day::Mon, Day::Wed, Day::Fri])
        );
        assert_eq!(
            parse("on tuesdays & thursdays at 5 pm"),
            utc_daily(&["17:00"], &[Day::Tue, Day::Thu])
        );
        assert_eq!(
            parse("every week on monday at 9"),
            utc_daily(&["09:00"], &[Day::Mon])
        );
        assert_eq!(parse("weekly"), utc_daily(&["09:00"], &[Day::Tue]));
        assert_eq!(
            parse("every sunday at midnight"),
            utc_daily(&["00:00"], &[Day::Sun])
        );
        assert_eq!(
            parse("every friday at 12am"),
            utc_daily(&["00:00"], &[Day::Fri])
        );
        assert_eq!(
            parse("every friday at 12pm"),
            utc_daily(&["12:00"], &[Day::Fri])
        );
    }

    #[test]
    fn natural_interval_phrasings() {
        let working_hours = |days: Vec<Day>| Schedule::Interval {
            every_minutes: 120,
            window: Some(Window {
                start: time("09:00"),
                end: time("17:00"),
                days,
            }),
            anchor_at: None,
            timezone: "UTC".into(),
        };
        for text in [
            "every 2 hours 9-17",
            "every 2 hours 9-5",
            "every two hours from 9 to 17",
            "every 2h between 9am and 5pm",
            "every 2 hrs 9am-5pm",
            "every 2 hours from 9:00 until 17:00",
        ] {
            assert_eq!(parse(text), working_hours(Vec::new()), "{text}");
        }
        assert_eq!(
            parse("every 2 hours 9-17 on weekdays"),
            working_hours(Day::WEEKDAYS.to_vec())
        );
        let plain = |every_minutes| Schedule::Interval {
            every_minutes,
            window: None,
            anchor_at: None,
            timezone: "UTC".into(),
        };
        assert_eq!(parse("every 30 minutes"), plain(30));
        assert_eq!(parse("every 15 min"), plain(15));
        assert_eq!(parse("every 90min"), plain(90));
        assert_eq!(parse("every hour"), plain(60));
        assert_eq!(parse("hourly"), plain(60));
        assert_eq!(parse("every half hour"), plain(30));
        assert_eq!(parse("every half an hour"), plain(30));
        assert_eq!(
            parse("every hour on weekends"),
            Schedule::Interval {
                every_minutes: 60,
                window: Some(Window {
                    start: time("00:00"),
                    end: time("00:00"),
                    days: Day::WEEKEND.to_vec()
                }),
                anchor_at: None,
                timezone: "UTC".into(),
            }
        );
        assert_eq!(
            parse("every 3 days at 9"),
            Schedule::Interval {
                every_minutes: 3 * MINUTES_PER_DAY,
                window: None,
                anchor_at: Some(ms("2026-12-16T09:00:00Z")),
                timezone: "UTC".into(),
            }
        );
        assert_eq!(
            parse("every other week on friday at 4pm"),
            Schedule::Interval {
                every_minutes: 2 * MINUTES_PER_WEEK,
                window: None,
                anchor_at: Some(ms("2026-12-18T16:00:00Z")),
                timezone: "UTC".into(),
            }
        );
        assert_eq!(
            parse("every other day at 7").describe(),
            "Every 2 days at 07:00 (UTC)"
        );
    }

    #[test]
    fn natural_monthly_phrasings() {
        let first_at_9 = Schedule::Monthly {
            day: 1,
            time: time("09:00"),
            timezone: "UTC".into(),
        };
        for text in [
            "1st of the month at 9am",
            "on the 1st of every month at 9",
            "monthly on the 1st at 9:00",
            "every month on day 1 at 9",
            "first of the month at 9am",
            "monthly",
        ] {
            assert_eq!(parse(text), first_at_9, "{text}");
        }
        assert_eq!(
            parse("on the 15th of each month at 10:30"),
            Schedule::Monthly {
                day: 15,
                time: time("10:30"),
                timezone: "UTC".into()
            }
        );
        assert_eq!(
            parse("last day of the month at 17:00"),
            Schedule::Monthly {
                day: 31,
                time: time("17:00"),
                timezone: "UTC".into()
            }
        );
    }

    #[test]
    fn natural_one_off_phrasings() {
        let once = |at: &str| Schedule::Once {
            at: ms(at),
            timezone: "UTC".into(),
        };
        assert_eq!(parse("tomorrow at 3pm"), once("2026-12-16T15:00:00Z"));
        assert_eq!(parse("at 3pm tomorrow"), once("2026-12-16T15:00:00Z"));
        assert_eq!(parse("tomorrow"), once("2026-12-16T09:00:00Z"));
        assert_eq!(parse("today at 18:00"), once("2026-12-15T18:00:00Z"));
        assert_eq!(parse("tonight"), once("2026-12-15T20:00:00Z"));
        assert_eq!(parse("in 2 hours"), once("2026-12-15T12:00:00Z"));
        assert_eq!(parse("in an hour"), once("2026-12-15T11:00:00Z"));
        assert_eq!(parse("in 45 minutes"), once("2026-12-15T10:45:00Z"));
        assert_eq!(parse("next monday at 9"), once("2026-12-21T09:00:00Z"));
        assert_eq!(parse("next tuesday"), once("2026-12-22T09:00:00Z"));
        assert_eq!(parse("friday at 4pm"), once("2026-12-18T16:00:00Z"));
        assert_eq!(
            parse("on 2027-01-04 at 08:15"),
            once("2027-01-04T08:15:00Z")
        );
        assert_eq!(parse("December 24 at 6pm"), once("2026-12-24T18:00:00Z"));
        assert_eq!(parse("jan 2nd at 9"), once("2027-01-02T09:00:00Z"));
    }

    #[test]
    fn natural_text_keeps_a_named_zone_and_reads_cron() {
        let tomorrow =
            Schedule::parse_natural_at("tomorrow at 3pm", utc(NOW), Some("Australia/Sydney"))
                .unwrap();
        assert_eq!(
            tomorrow,
            Schedule::Once {
                at: ms("2026-12-16T04:00:00Z"),
                timezone: "Australia/Sydney".into()
            }
        );
        assert_eq!(
            parse("every weekday at 8 in America/New_York"),
            daily(&["08:00"], Day::WEEKDAYS.to_vec(), "America/New_York")
        );
        assert_eq!(
            parse("daily at 9 europe/london"),
            daily(&["09:00"], Vec::new(), "Europe/London")
        );
        assert_eq!(
            parse("0 9 * * 1-5"),
            Schedule::Cron {
                expr: "0 9 * * 1-5".into(),
                timezone: "UTC".into()
            }
        );
        assert_eq!(
            parse("cron */15 * * * *"),
            Schedule::Cron {
                expr: "*/15 * * * *".into(),
                timezone: "UTC".into()
            }
        );
        assert!(parse_error("cron 0 9 * *").contains("five fields"));
        assert!(parse_error("cron 0 0 30 2 *").contains("never runs"));
    }

    #[test]
    fn natural_text_reads_times_the_way_people_say_them() {
        let now = Utc.with_ymd_and_hms(2026, 12, 31, 23, 30, 0).unwrap();
        for (text, expected) in [
            ("every evening at 6", "Every day at 18:00 (Australia/Sydney)"),
            ("every night at 10", "Every day at 22:00 (Australia/Sydney)"),
            ("every sunday evening at 6:30", "Sundays at 18:30 (Australia/Sydney)"),
            ("every morning at 8", "Every day at 08:00 (Australia/Sydney)"),
            ("every evening at 6am", "Every day at 06:00 (Australia/Sydney)"),
            ("every day at 9 in the morning and 7 in the evening", "Every day at 09:00 and 19:00 (Australia/Sydney)"),
            ("daily at 9am Sydney time", "Every day at 09:00 (Australia/Sydney)"),
            ("weekdays at 8:30am AEDT", "Weekdays at 08:30 (Australia/Sydney)"),
            ("every day 9:00 (Europe/London)", "Every day at 09:00 (Europe/London)"),
            ("every business day around 9am", "Weekdays at 09:00 (Australia/Sydney)"),
            ("fortnightly on Monday at 9am", "Every 2 weeks at 09:00 on Mondays (Australia/Sydney)"),
            ("tonight at 8", "Once on Fri 1 Jan 2027 at 20:00 (Australia/Sydney)"),
            ("2 January 2027 at 9am", "Once on Sat 2 Jan 2027 at 09:00 (Australia/Sydney)"),
            ("2nd of January at 9am", "Once on Sat 2 Jan 2027 at 09:00 (Australia/Sydney)"),
            ("January 2 2028 at 9am", "Once on Sun 2 Jan 2028 at 09:00 (Australia/Sydney)"),
            ("2027-01-02T09:00", "Once on Sat 2 Jan 2027 at 09:00 (Australia/Sydney)"),
        ] {
            let read = Schedule::parse_natural_at(text, now, Some("Australia/Sydney")).map(|schedule| schedule.describe());
            assert_eq!(read.as_deref(), Ok(expected), "{text}");
        }
    }

    /// Friday 1 January 2027, 10:30 in Sydney.
    fn read_in_sydney(text: &str) -> Result<String, String> {
        let now = Utc.with_ymd_and_hms(2026, 12, 31, 23, 30, 0).unwrap();
        Schedule::parse_natural_at(text, now, Some("Australia/Sydney")).map(|schedule| schedule.describe().replace(" (Australia/Sydney)", "")).map_err(|error| error.0)
    }

    #[test]
    fn each_time_keeps_its_own_part_of_the_day() {
        for (text, expected) in [
            ("every morning at 9 and every evening at 6", "Every day at 09:00 and 18:00"),
            ("every morning at 8 and every evening at 8", "Every day at 08:00 and 20:00"),
            ("at 9 every morning and at 6 every evening", "Every day at 09:00 and 18:00"),
            ("every day at 9 and every evening at 7", "Every day at 09:00 and 19:00"),
            ("every day at 7 and 8 in the evening", "Every day at 19:00 and 20:00"),
            ("every day at 9 and 7 in the evening", "Every day at 09:00 and 19:00"),
            ("every evening at 7 and 9 in the morning", "Every day at 09:00 and 19:00"),
            ("every day at 6 and 9 in the morning and 7 in the evening", "Every day at 06:00, 09:00 and 19:00"),
            ("every evening at 6 and 7", "Every day at 18:00 and 19:00"),
            ("at 6 tomorrow evening", "Once on Sat 2 Jan 2027 at 18:00"),
            ("8am every morning", "Every day at 08:00"),
            ("every evening on weekdays at 6", "Weekdays at 18:00"),
        ] {
            assert_eq!(read_in_sydney(text).as_deref(), Ok(expected), "{text}");
        }
    }

    #[test]
    fn a_part_of_the_day_without_a_time_uses_its_usual_time() {
        for (text, expected) in [
            ("every day in the evening", "Every day at 18:00"),
            ("every day in the afternoon", "Every day at 15:00"),
            ("tomorrow in the evening", "Once on Sat 2 Jan 2027 at 18:00"),
            ("every day in the evening at 7", "Every day at 19:00"),
            ("every morning and evening", "Every day at 09:00 and 18:00"),
            ("every morning at 8 and evening", "Every day at 08:00 and 18:00"),
        ] {
            assert_eq!(read_in_sydney(text).as_deref(), Ok(expected), "{text}");
        }
        assert!(read_in_sydney("every morning and evening at 8").unwrap_err().contains("each part of the day"));
        assert!(read_in_sydney("every 30 minutes in the morning").unwrap_err().contains("range of hours"));
    }

    #[test]
    fn a_night_goes_on_after_midnight() {
        for (text, expected) in [
            ("tonight at 12", "Once on Sat 2 Jan 2027 at 00:00"),
            ("tonight at midnight", "Once on Sat 2 Jan 2027 at 00:00"),
            ("tonight at 1am", "Once on Sat 2 Jan 2027 at 01:00"),
            ("tomorrow night at 12", "Once on Sun 3 Jan 2027 at 00:00"),
            ("friday night at 12", "Once on Sat 2 Jan 2027 at 00:00"),
            ("every saturday night at 12:30", "Sundays at 00:30"),
            ("every friday night at 11", "Fridays at 23:00"),
            ("every night at 12", "Every day at 00:00"),
            ("every friday at midnight", "Fridays at 00:00"),
            ("at 12 every friday night", "Saturdays at 00:00"),
            ("every friday at 1am at night", "Fridays at 01:00"),
            ("tonight at 8 at night", "Once on Fri 1 Jan 2027 at 20:00"),
        ] {
            assert_eq!(read_in_sydney(text).as_deref(), Ok(expected), "{text}");
        }
        assert!(read_in_sydney("every friday night at 11 and 12").unwrap_err().contains("next day"));
        let after_midnight = Utc.with_ymd_and_hms(2026, 12, 31, 13, 30, 0).unwrap();
        let at_one = Schedule::parse_natural_at("tonight at 1am", after_midnight, Some("Australia/Sydney")).unwrap();
        assert_eq!(at_one.describe(), "Once on Fri 1 Jan 2027 at 01:00 (Australia/Sydney)");
    }

    #[test]
    fn words_one_routine_cannot_follow_are_refused() {
        for text in ["every monday at 9 and friday at 5pm", "every weekday morning at 8:30 and friday evening at 5", "every day at 9 and every friday at 5pm", "at 9 on mondays and at 10 on tuesdays", "every monday morning and friday evening"] {
            assert!(read_in_sydney(text).unwrap_err().contains("separate routine"), "{text}");
        }
        assert!(read_in_sydney("every 1st and 15th at 9am").unwrap_err().contains("one day of the month"));
        for (text, expected) in [
            ("every monday at 9 and friday at 9", "Mondays and Fridays at 09:00"),
            ("every monday morning at 9 and monday evening at 6", "Mondays at 09:00 and 18:00"),
            ("every monday and friday at 9 and 5pm", "Mondays and Fridays at 09:00 and 17:00"),
            ("every monday at 9 and friday", "Mondays and Fridays at 09:00"),
        ] {
            assert_eq!(read_in_sydney(text).as_deref(), Ok(expected), "{text}");
        }
    }

    #[test]
    fn natural_text_errors_say_what_is_wrong() {
        assert!(parse_error("").contains("every weekday at 8"));
        assert!(parse_error("whenever you like").contains("“whenever”"));
        assert!(parse_error("every 2 minutes").contains("every 5 minutes"));
        assert!(parse_error("every 2 hours at 9").contains("range of hours"));
        assert!(parse_error("every weekday 9-17").contains("needs an interval"));
        assert!(parse_error("today at 9").contains("already passed"));
        assert!(parse_error("tomorrow at 25").contains("“25”"));
        assert!(parse_error("in a while").contains("how long"));
        assert!(parse_error("every 2 hours every 3 hours").contains("one interval"));
        assert!(parse_error("1st of the month on mondays").contains("day of the month"));
        assert!(parse_error("tomorrow at 9 and 10").contains("one time"));
        assert!(parse_error("next at 9").contains("Name a day"));
        assert!(parse_error("every day at 9 in Mars/Base").contains("“Mars/Base”"));
        assert!(parse_error("february 30").contains("no day 30"));
    }

    #[test]
    fn descriptions_read_naturally() {
        assert_eq!(
            parse("every weekday at 8").describe(),
            "Weekdays at 08:00 (UTC)"
        );
        assert_eq!(
            utc_daily(&["17:00", "08:00"], &[]).describe(),
            "Every day at 08:00 and 17:00 (UTC)"
        );
        assert_eq!(
            daily(&["09:00"], vec![Day::Mon, Day::Fri], "").describe(),
            "Mondays and Fridays at 09:00"
        );
        assert_eq!(
            parse("every 2 hours 9-17 on weekdays").describe(),
            "Every 2 hours from 09:00 to 17:00 on weekdays (UTC)"
        );
        assert_eq!(
            parse("every 30 minutes").describe(),
            "Every 30 minutes (UTC)"
        );
        assert_eq!(
            parse("every other week on friday at 4pm").describe(),
            "Every 2 weeks at 16:00 on Fridays (UTC)"
        );
        assert_eq!(
            parse("on the 2nd of every month at 9").describe(),
            "On the 2nd of every month at 09:00 (UTC)"
        );
        assert_eq!(
            parse("last day of the month at 9").describe(),
            "On the last day of every month at 09:00 (UTC)"
        );
        assert_eq!(
            parse("tomorrow at 3pm").describe(),
            "Once on Wed 16 Dec 2026 at 15:00 (UTC)"
        );
        assert_eq!(parse("0 9 * * *").describe(), "Cron 0 9 * * * (UTC)");
    }

    #[test]
    fn legacy_dusk_schedules_convert() {
        assert_eq!(
            Schedule::from_legacy(
                &json!({ "type": "cron", "expression": "0 9 * * *", "timeZone": "Australia/Sydney" })
            ),
            Some(Schedule::Cron {
                expr: "0 9 * * *".into(),
                timezone: "Australia/Sydney".into()
            })
        );
        assert_eq!(
            Schedule::from_legacy(
                &json!({ "type": "daily", "time": "08:30", "weekdays": [1, 2, 3, 4, 5] })
            ),
            Some(daily(&["08:30"], Day::WEEKDAYS.to_vec(), ""))
        );
        assert_eq!(
            Schedule::from_legacy(
                &json!({ "type": "daily", "time": "08:30", "weekdays": [0, 1, 2, 3, 4, 5, 6] })
            ),
            Some(daily(&["08:30"], Vec::new(), ""))
        );
        assert_eq!(
            Schedule::from_legacy(&json!({ "type": "once", "at": 1_800_000_000_000_i64 })),
            Some(Schedule::Once {
                at: 1_800_000_000_000,
                timezone: String::new()
            })
        );
        assert_eq!(
            Schedule::from_legacy(
                &json!({ "type": "interval", "everyMinutes": 60, "anchorAt": 5 })
            ),
            Some(Schedule::Interval {
                every_minutes: 60,
                window: None,
                anchor_at: Some(5),
                timezone: String::new()
            })
        );
        assert_eq!(
            Schedule::from_legacy(&json!({
                "type": "interval", "everyMinutes": 30, "anchorAt": 5, "weekdays": [0, 6],
                "window": { "start": "09:00", "end": "12:00" },
            })),
            Some(Schedule::Interval {
                every_minutes: 30,
                window: Some(Window {
                    start: time("09:00"),
                    end: time("12:00"),
                    days: vec![Day::Sat, Day::Sun]
                }),
                anchor_at: None,
                timezone: String::new(),
            })
        );
        assert_eq!(
            Schedule::from_legacy(
                &json!({ "type": "interval", "everyMinutes": 30, "anchorAt": 5, "weekdays": [1] })
            ),
            Some(Schedule::Interval {
                every_minutes: 30,
                window: Some(Window {
                    start: time("00:00"),
                    end: time("00:00"),
                    days: vec![Day::Mon]
                }),
                anchor_at: None,
                timezone: String::new(),
            })
        );
        assert_eq!(
            Schedule::from_legacy(&json!({ "suggested": "Mondays at 9am" })),
            Some(daily(&["09:00"], vec![Day::Mon], ""))
        );
        let current = json!({ "kind": "monthly", "day": 3, "time": "07:00" });
        assert_eq!(
            Schedule::from_legacy(&current),
            Some(Schedule::Monthly {
                day: 3,
                time: time("07:00"),
                timezone: String::new()
            })
        );
        for unknown in [
            json!({ "type": "limit_reset", "engine": "claude", "repeat": "once", "at": null }),
            json!({ "type": "cron", "expression": "bad", "timeZone": "UTC" }),
            json!({ "type": "daily", "time": "25:00" }),
            json!({ "type": "interval", "everyMinutes": 1, "anchorAt": 0 }),
            json!(null),
            json!({ "suggested": "whenever" }),
        ] {
            assert_eq!(Schedule::from_legacy(&unknown), None, "{unknown}");
        }
    }

    fn open_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(crate::store::DB_FILE)).unwrap();
        (dir, store)
    }

    fn routine(name: &str, schedule: Schedule, enabled: bool) -> Routine {
        Routine {
            name: name.into(),
            prompt: "Do it".into(),
            schedule_v2: Some(schedule),
            enabled,
            ..Routine::default()
        }
    }

    fn hourly() -> Schedule {
        Schedule::Interval {
            every_minutes: 60,
            window: None,
            anchor_at: None,
            timezone: "UTC".into(),
        }
    }

    #[test]
    fn upsert_sets_the_next_run_and_keeps_it_until_the_schedule_changes() -> Result<()> {
        let (_dir, store) = open_store();
        let now = ms("2026-12-15T10:20:00Z");
        let saved = store.routine_upsert_at(&routine("Check", hourly(), true), now)?;
        assert!(!saved.id.is_empty());
        assert_eq!(saved.next_run_at, Some(ms("2026-12-15T11:00:00Z")));
        let later = ms("2026-12-15T13:30:00Z");
        let renamed = store.routine_upsert_at(
            &Routine {
                name: "Check 2".into(),
                next_run_at: None,
                ..saved.clone()
            },
            later,
        )?;
        assert_eq!(renamed.next_run_at, saved.next_run_at);
        let moved = store.routine_upsert_at(
            &Routine {
                schedule_v2: Some(daily(&["18:00"], Vec::new(), "UTC")),
                ..renamed.clone()
            },
            later,
        )?;
        assert_eq!(moved.next_run_at, Some(ms("2026-12-15T18:00:00Z")));
        let off = store.routine_upsert_at(
            &Routine {
                enabled: false,
                ..moved
            },
            later,
        )?;
        assert_eq!(off.next_run_at, None);
        assert_eq!(store.routines_list()?, std::slice::from_ref(&off));
        assert_eq!(store.routine_get(&off.id)?, Some(off));
        assert!(store
            .routine_upsert(&Routine {
                name: " ".into(),
                ..Routine::default()
            })
            .is_err());
        let invalid = routine("Bad", daily(&["08:00"], Vec::new(), "Nowhere/Land"), true);
        assert!(store.routine_upsert(&invalid).is_err());
        Ok(())
    }

    #[test]
    fn due_routines_run_once_for_missed_slots() -> Result<()> {
        let (_dir, store) = open_store();
        let created = ms("2026-12-15T08:30:00Z");
        let due = store.routine_upsert_at(&routine("Hourly", hourly(), true), created)?;
        let off = store.routine_upsert_at(&routine("Off", hourly(), false), created)?;
        store.routine_upsert_at(
            &Routine {
                name: "No schedule".into(),
                enabled: true,
                ..Routine::default()
            },
            created,
        )?;
        assert_eq!(
            store.routines_next_wake()?,
            Some(ms("2026-12-15T09:00:00Z"))
        );
        assert!(store.routines_due(ms("2026-12-15T08:59:00Z"))?.is_empty());
        let reopened = ms("2026-12-15T13:10:00Z");
        let listed: Vec<String> = store
            .routines_due(reopened)?
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(listed, std::slice::from_ref(&due.id));

        let run = store.run_start(&due.id, reopened)?;
        assert_eq!(run.status, RunStatus::Running);
        let after = store.routine_get(&due.id)?.unwrap();
        assert_eq!(after.last_run_at, Some(reopened));
        assert_eq!(after.next_run_at, Some(ms("2026-12-15T14:00:00Z")));
        assert!(store.routines_due(reopened)?.is_empty());

        let manual = store.run_start(&off.id, reopened)?;
        assert_eq!(store.routine_get(&off.id)?.unwrap().next_run_at, None);
        store.run_finish(
            &manual.id,
            RunStatus::Ok,
            "Done",
            Some("msg-1"),
            reopened + 5,
        )?;
        let runs = store.runs_list(&off.id, 10)?;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].summary, "Done");
        assert_eq!(runs[0].chat_message_id.as_deref(), Some("msg-1"));
        assert_eq!(runs[0].finished_at, Some(reopened + 5));
        assert!(store.run_start("missing", reopened).is_err());
        assert!(store
            .run_finish(&run.id, RunStatus::Running, "", None, 0)
            .is_err());
        assert!(store
            .run_finish("missing", RunStatus::Ok, "", None, 0)
            .is_err());

        let once = store.routine_upsert_at(
            &routine(
                "Once",
                Schedule::Once {
                    at: ms("2026-12-15T14:00:00Z"),
                    timezone: String::new(),
                },
                true,
            ),
            reopened,
        )?;
        store.run_start(&once.id, ms("2026-12-15T14:00:00Z"))?;
        assert_eq!(store.routine_get(&once.id)?.unwrap().next_run_at, None);
        Ok(())
    }

    #[test]
    fn three_failures_in_a_row_pause_a_routine_until_it_is_turned_on() -> Result<()> {
        let (_dir, store) = open_store();
        let start = ms("2026-12-15T08:30:00Z");
        let saved = store.routine_upsert_at(&routine("Flaky", hourly(), true), start)?;
        let run_with = |status, at| -> Result<Routine> {
            let run = store.run_start(&saved.id, at)?;
            store.run_finish(&run.id, status, "", None, at + 1)?;
            Ok(store.routine_get(&saved.id)?.unwrap())
        };
        assert_eq!(run_with(RunStatus::Failed, start)?.consecutive_failures, 1);
        assert_eq!(run_with(RunStatus::Skipped, start)?.consecutive_failures, 1);
        assert_eq!(
            run_with(RunStatus::NeedsApproval, start)?.consecutive_failures,
            0
        );
        run_with(RunStatus::Failed, start)?;
        let second = run_with(RunStatus::Failed, start)?;
        assert!(second.enabled);
        let paused = run_with(RunStatus::Failed, start)?;
        assert_eq!(paused.consecutive_failures, 3);
        assert!(!paused.enabled);
        assert_eq!(paused.next_run_at, None);
        assert_eq!(paused.paused_reason.as_deref(), Some(AUTO_PAUSE_REASON));
        assert!(store.routines_due(i64::MAX)?.is_empty());

        let mut workspace = store.load()?;
        workspace.routines[0].last_run_at = None;
        workspace.routines[0].consecutive_failures = 0;
        store.save(&workspace)?;
        let kept = store.routine_get(&saved.id)?.unwrap();
        assert_eq!(kept, paused);

        let later = ms("2026-12-15T12:10:00Z");
        let resumed = store.routine_upsert_at(
            &Routine {
                enabled: true,
                ..kept
            },
            later,
        )?;
        assert_eq!(resumed.consecutive_failures, 0);
        assert_eq!(resumed.paused_reason, None);
        assert_eq!(resumed.next_run_at, Some(ms("2026-12-15T13:00:00Z")));
        Ok(())
    }

    #[test]
    fn run_history_keeps_the_newest_two_hundred_and_closes_interrupted_runs() -> Result<()> {
        let (_dir, store) = open_store();
        let saved = store.routine_upsert_at(&routine("Busy", hourly(), true), 0)?;
        let other = store.routine_upsert_at(&routine("Other", hourly(), true), 0)?;
        let other_run = store.run_start(&other.id, 1)?;
        let mut last = None;
        for at in 0..(RUNS_KEPT_PER_ROUTINE as i64 + 5) {
            last = Some(store.run_start(&saved.id, 1_000 + at)?);
        }
        let all = store.runs_list(&saved.id, 1_000)?;
        assert_eq!(all.len(), RUNS_KEPT_PER_ROUTINE);
        assert_eq!(all[0], last.unwrap());
        assert_eq!(all.last().unwrap().started_at, 1_005);
        assert_eq!(store.runs_list(&saved.id, 3)?.len(), 3);
        assert_eq!(store.runs_list(&other.id, 10)?, [other_run]);

        let closed = store.runs_close_interrupted(9_999, "Silas closed during this run.")?;
        assert_eq!(closed, RUNS_KEPT_PER_ROUTINE + 1);
        let run = &store.runs_list(&other.id, 1)?[0];
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.finished_at, Some(9_999));
        assert_eq!(
            store.routine_get(&other.id)?.unwrap().consecutive_failures,
            0
        );

        assert!(store.routine_delete(&saved.id)?);
        assert!(!store.routine_delete(&saved.id)?);
        assert!(store.runs_list(&saved.id, 10)?.is_empty());
        let mut workspace = store.load()?;
        workspace.routines.clear();
        store.save(&workspace)?;
        assert!(store.runs_list(&other.id, 10)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_version_3_database_upgrades_its_routines() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(crate::store::DB_FILE);
        {
            let mut store_v3 = Connection::open(&path)?;
            let transaction = store_v3.transaction()?;
            transaction.execute_batch(include_str!("../tests/fixtures/store_v3.sql"))?;
            transaction.commit()?;
        }
        let store = Store::open(&path)?;
        let version: i64 =
            store
                .lock()?
                .query_row("SELECT version FROM schema_version", [], |row| row.get(0))?;
        assert_eq!(version, 12);
        assert!(store.routines_list()?.iter().all(|routine| !routine.triggers.any()));
        let routines = store.routines_list()?;
        assert_eq!(routines.len(), 4);
        assert_eq!(routines[0].name, "Morning review");
        assert_eq!(
            routines[0].schedule_v2,
            Some(daily(&["08:30"], Day::WEEKDAYS.to_vec(), ""))
        );
        assert_eq!(
            routines[1].schedule_v2,
            Some(Schedule::Cron {
                expr: "0 9 * * *".into(),
                timezone: "Australia/Sydney".into()
            })
        );
        assert_eq!(
            routines[2].schedule_v2,
            Some(daily(&["09:00"], vec![Day::Mon], ""))
        );
        assert_eq!(routines[3].schedule_v2, None);
        assert_eq!(
            routines[3].schedule,
            json!({ "type": "limit_reset", "engine": "claude" })
        );
        assert!(routines
            .iter()
            .all(|routine| !routine.enabled && routine.next_run_at.is_none()));
        assert!(routines[0].was_enabled);
        assert_eq!(store.load()?.bots[0].name, "Scout");
        assert_eq!(store.connector_list()?[0].name, "Jobs");

        let enabled = store.routine_upsert(&Routine {
            enabled: true,
            ..routines[0].clone()
        })?;
        assert!(enabled.next_run_at.is_some());
        let run = store.run_start(&enabled.id, crate::memory::now_ms())?;
        drop(store);
        let store = Store::open(&path)?;
        assert_eq!(store.runs_list(&enabled.id, 5)?, [run]);
        Ok(())
    }
}
