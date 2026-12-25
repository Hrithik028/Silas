use std::time::Duration;

use anyhow::Result;
use silas_core::model::Routine;
use silas_core::routines::{RoutineRun, RunStatus};
use silas_core::Store;
use tauri::{AppHandle, Emitter, Manager};

use super::view::run_view;
use super::Routines;
use crate::state::{now_ms, Shared};

/// The longest the scheduler sleeps, so it notices a changed system clock or a computer that slept.
pub const MAX_SLEEP: Duration = Duration::from_secs(60);
/// Lets the window load before runs missed while the app was closed start.
const STARTUP_DELAY: Duration = Duration::from_secs(8);
const RETRY_OPEN: Duration = Duration::from_secs(30);
pub const BUSY: &str = "Skipped: the previous run was still going.";
pub const INTERRUPTED: &str = "Silas closed before this run finished.";

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        now_ms()
    }
}

/// A due routine the scheduler recorded a run for.
pub enum Due {
    Start(Box<Routine>, RoutineRun),
    Skipped(RoutineRun),
}

/// Records a run for every routine due now and moves each one's next run past now, so runs missed
/// while the app was closed run once. A routine still running from before gets a skipped run.
pub fn take_due(store: &Store, routines: &Routines, clock: &dyn Clock) -> Result<Vec<Due>> {
    let now = clock.now_ms();
    let mut due = Vec::new();
    for routine in store.routines_due(now)? {
        let run = store.run_start(&routine.id, now)?;
        if !routines.claim(&routine.id) {
            due.push(Due::Skipped(store.run_finish(&run.id, RunStatus::Skipped, BUSY, None, now)?));
            continue;
        }
        let fresh = store.routine_get(&routine.id)?.unwrap_or(routine);
        due.push(Due::Start(Box::new(fresh), run));
    }
    Ok(due)
}

/// How long to sleep before the next routine is due.
pub fn sleep_for(next_wake: Option<i64>, clock: &dyn Clock) -> Duration {
    let cap = i64::try_from(MAX_SLEEP.as_millis()).unwrap_or(i64::MAX);
    next_wake.map_or(MAX_SLEEP, |at| Duration::from_millis(u64::try_from((at - clock.now_ms()).clamp(0, cap)).unwrap_or(0)))
}

pub async fn run(app: AppHandle) {
    tokio::time::sleep(STARTUP_DELAY).await;
    let state = loop {
        match app.state::<Shared>().get() {
            Ok(state) => break state,
            Err(error) => {
                eprintln!("Routines wait for the data store: {error}");
                tokio::time::sleep(RETRY_OPEN).await;
            }
        }
    };
    let clock = SystemClock;
    if let Err(error) = state.store.runs_close_interrupted(clock.now_ms(), INTERRUPTED) {
        eprintln!("Could not close interrupted routine runs: {error:#}");
    }
    tauri::async_runtime::spawn(super::events::run(app.clone(), state.clone()));
    loop {
        match take_due(&state.store, &state.routines, &clock) {
            Ok(due) => {
                for item in due {
                    match item {
                        Due::Start(routine, run) => super::start_run(app.clone(), state.clone(), *routine, run, Vec::new()),
                        Due::Skipped(run) => {
                            let _ = app.emit("routine:run", run_view(&run, None));
                        }
                    }
                }
            }
            Err(error) => eprintln!("Could not start due routines: {error:#}"),
        }
        let wait = sleep_for(state.store.routines_next_wake().unwrap_or_default(), &clock);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = state.routines.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};

    use chrono::{TimeZone, Utc};
    use silas_core::routines::{ClockTime, Day, Schedule};

    use super::*;

    struct ManualClock(AtomicI64);

    impl ManualClock {
        fn at(ms: i64) -> Self {
            Self(AtomicI64::new(ms))
        }

        fn set(&self, ms: i64) {
            self.0.store(ms, Ordering::SeqCst);
        }
    }

    impl Clock for ManualClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn utc(day: u32, hour: u32, minute: u32) -> i64 {
        Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0).unwrap().timestamp_millis()
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("silas.db")).unwrap();
        (dir, store)
    }

    fn weekdays_at_eight() -> Schedule {
        Schedule::Daily { times: vec![ClockTime::new(8, 0).unwrap()], days: Day::WEEKDAYS.to_vec(), timezone: "UTC".into() }
    }

    fn add(store: &Store, name: &str, enabled: bool, schedule: Schedule, now: i64) -> Routine {
        store.routine_upsert_at(&Routine { name: name.into(), enabled, schedule_v2: Some(schedule), ..Routine::default() }, now).unwrap()
    }

    fn started(due: &[Due]) -> Vec<String> {
        due.iter()
            .filter_map(|d| match d {
                Due::Start(routine, _) => Some(routine.name.clone()),
                Due::Skipped(_) => None,
            })
            .collect()
    }

    #[test]
    fn it_sleeps_until_the_earliest_routine_but_never_longer_than_a_minute() {
        let clock = ManualClock::at(1_000_000);
        assert_eq!(sleep_for(None, &clock), MAX_SLEEP);
        assert_eq!(sleep_for(Some(1_000_000 + 5_000), &clock), Duration::from_secs(5));
        assert_eq!(sleep_for(Some(1_000_000 + 3_600_000), &clock), MAX_SLEEP);
        assert_eq!(sleep_for(Some(1_000_000 - 9_000), &clock), Duration::ZERO);
    }

    #[test]
    fn the_scheduler_wakes_for_the_earliest_of_several_routines() {
        let (_dir, store) = store();
        let monday_7 = utc(14, 7, 0);
        add(&store, "brief", true, weekdays_at_eight(), monday_7);
        let half_hourly = Schedule::Interval { every_minutes: 30, window: None, anchor_at: None, timezone: "UTC".into() };
        add(&store, "check", true, half_hourly, monday_7);
        add(&store, "paused", false, weekdays_at_eight(), monday_7);
        let clock = ManualClock::at(utc(14, 7, 29) + 30_000);
        assert_eq!(store.routines_next_wake().unwrap(), Some(utc(14, 7, 30)));
        assert_eq!(sleep_for(store.routines_next_wake().unwrap(), &clock), Duration::from_secs(30));
    }

    #[test]
    fn a_routine_starts_once_at_its_time_and_moves_to_the_next_slot() {
        let (_dir, store) = store();
        let routines = Routines::default();
        let monday_7 = utc(14, 7, 0);
        let routine = add(&store, "brief", true, weekdays_at_eight(), monday_7);
        assert_eq!(routine.next_run_at, Some(utc(14, 8, 0)));

        let clock = ManualClock::at(utc(14, 7, 59));
        assert!(take_due(&store, &routines, &clock).unwrap().is_empty());

        clock.set(utc(14, 8, 0));
        let due = take_due(&store, &routines, &clock).unwrap();
        assert_eq!(started(&due), ["brief"]);
        let Due::Start(fresh, run) = &due[0] else { unreachable!() };
        assert_eq!(fresh.next_run_at, Some(utc(15, 8, 0)));
        assert_eq!(fresh.last_run_at, Some(utc(14, 8, 0)));
        assert_eq!(run.status, RunStatus::Running);
        assert!(take_due(&store, &routines, &clock).unwrap().is_empty(), "the same slot never runs twice");
    }

    #[test]
    fn runs_missed_while_closed_catch_up_once_not_once_per_slot() {
        let (_dir, store) = store();
        let routines = Routines::default();
        let friday_7 = utc(11, 7, 0);
        let routine = add(&store, "brief", true, weekdays_at_eight(), friday_7);
        let clock = ManualClock::at(utc(17, 12, 0));
        let due = take_due(&store, &routines, &clock).unwrap();
        assert_eq!(started(&due), ["brief"], "four missed weekdays run once");
        assert_eq!(store.routine_get(&routine.id).unwrap().unwrap().next_run_at, Some(utc(18, 8, 0)));
        routines.release(&routine.id);
        assert!(take_due(&store, &routines, &clock).unwrap().is_empty());
        assert_eq!(store.runs_list(&routine.id, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_routine_still_running_gets_a_skipped_run_instead_of_a_second_one() {
        let (_dir, store) = store();
        let routines = Routines::default();
        let routine = add(&store, "brief", true, weekdays_at_eight(), utc(14, 7, 0));
        assert!(routines.claim(&routine.id));
        let due = take_due(&store, &routines, &ManualClock::at(utc(14, 8, 0))).unwrap();
        assert!(started(&due).is_empty());
        let Due::Skipped(run) = &due[0] else { panic!("expected a skipped run") };
        assert_eq!((run.status, run.summary.as_str()), (RunStatus::Skipped, BUSY));
        assert_eq!(store.routine_get(&routine.id).unwrap().unwrap().next_run_at, Some(utc(15, 8, 0)));
        assert!(routines.is_running(&routine.id), "the first run keeps its claim");
    }

    #[test]
    fn paused_routines_never_run_and_turning_one_on_waits_for_its_next_slot() {
        let (_dir, store) = store();
        let routines = Routines::default();
        let paused = add(&store, "brief", false, weekdays_at_eight(), utc(11, 7, 0));
        let clock = ManualClock::at(utc(17, 12, 0));
        assert!(take_due(&store, &routines, &clock).unwrap().is_empty());
        let on = store.routine_upsert_at(&Routine { enabled: true, ..paused }, clock.now_ms()).unwrap();
        assert_eq!(on.next_run_at, Some(utc(18, 8, 0)));
        assert!(take_due(&store, &routines, &clock).unwrap().is_empty());
    }
}
