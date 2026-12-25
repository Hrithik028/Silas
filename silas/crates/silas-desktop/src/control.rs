//! Who holds the desktop, and the person taking it back.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Result};

pub const TAKEN_BACK: &str = "The person took back control of the computer. Don't use their apps again until they send you a message; tell them where you stopped.";

/// Mouse movement, in pixels, that counts as the person stepping in while a bot acts. Less can be
/// a knocked desk.
const NUDGE: u32 = 24;
/// How long the mouse must rest before a bot acts: the person may have just pressed Approve.
const REST: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonInput {
    Escape,
    /// `in_silas`: Silas's own window gets it, so the person is talking to Silas, not stepping in.
    Key { in_silas: bool },
    /// A mouse button or the wheel, at a point on the screen.
    Click { x: i32, y: i32, in_silas: bool },
    /// The mouse moved this many pixels.
    Moved(u32),
}

struct Hold {
    turn: u64,
    bot: String,
    /// Changes with every step, so an old timer can't end a newer hold.
    step: u64,
    permit: Permit,
    acting: bool,
    moved: u32,
    last_move: Option<Instant>,
    on_end: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Default)]
struct State {
    /// How often the person took control back, and how many of those came before their newest message.
    stops: u64,
    forgiven: u64,
    turns: u64,
    steps: u64,
    hold: Option<Hold>,
}

/// Lets the input of one step through until the person steps in or the step is given up.
#[derive(Clone, Default)]
pub struct Permit {
    taken: Arc<AtomicBool>,
    over: Arc<AtomicBool>,
}

impl Permit {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.taken.load(Ordering::SeqCst), TAKEN_BACK);
        ensure!(!self.over.load(Ordering::SeqCst), "This step was stopped.");
        Ok(())
    }

    /// Stops what still runs under this permit.
    pub fn end(&self) {
        self.over.store(true, Ordering::SeqCst);
    }
}

/// Security invariant: one bot turn at a time holds the desktop, and after the person takes it
/// back no turn gets it until they send a message.
#[derive(Default)]
pub struct Control(Mutex<State>);

/// Runs while the state is locked, so the next hold can't begin before this one's notice is gone.
fn finish(mut hold: Hold) {
    hold.permit.end();
    if let Some(on_end) = hold.on_end.take() {
        on_end();
    }
}

impl Control {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A bot's turn begins.
    pub fn turn(self: &Arc<Self>) -> Turn {
        let mut state = self.state();
        state.turns += 1;
        Turn { control: self.clone(), id: state.turns, forgiven: Mutex::new(state.forgiven) }
    }

    /// The person sent a message, so bots may use the desktop again.
    pub fn person_wrote(&self) {
        let mut state = self.state();
        state.forgiven = state.stops;
    }

    /// Takes the person's own input; true when it ended a bot's control.
    pub fn input(&self, input: PersonInput, now: Instant) -> bool {
        let mut state = self.state();
        let Some(mut hold) = state.hold.take() else { return false };
        let takes = match input {
            PersonInput::Escape => true,
            PersonInput::Key { in_silas } | PersonInput::Click { in_silas, .. } => !in_silas,
            PersonInput::Moved(distance) => {
                hold.last_move = Some(now);
                if hold.acting {
                    hold.moved = hold.moved.saturating_add(distance);
                }
                hold.moved >= NUDGE
            }
        };
        if takes {
            hold.permit.taken.store(true, Ordering::SeqCst);
            state.stops += 1;
            finish(hold);
        } else {
            state.hold = Some(hold);
        }
        takes
    }

    fn release(&self, of: impl Fn(&Hold) -> bool) {
        let mut state = self.state();
        if state.hold.as_ref().is_some_and(of) {
            if let Some(hold) = state.hold.take() {
                finish(hold);
            }
        }
    }

    /// Runs `clean` while nobody holds the desktop, or not at all.
    pub fn when_free(&self, clean: impl FnOnce()) {
        let state = self.state();
        if state.hold.is_none() {
            clean();
        }
    }
}

/// One bot turn's claim on the desktop; it lets go when dropped.
pub struct Turn {
    control: Arc<Control>,
    id: u64,
    forgiven: Mutex<u64>,
}

impl Turn {
    /// The turn read a message the person sent while it ran.
    pub fn message_read(&self) {
        let forgiven = self.control.state().forgiven;
        *self.forgiven.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = forgiven;
    }

    pub fn check(&self) -> Result<()> {
        let forgiven = *self.forgiven.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        ensure!(self.control.state().stops <= forgiven, TAKEN_BACK);
        Ok(())
    }

    /// Takes the desktop, or keeps it; true when it was free, so the caller must now call [`Turn::guard`].
    pub fn hold(&self, bot: &str) -> Result<bool> {
        self.check()?;
        let mut state = self.control.state();
        state.steps += 1;
        let step = state.steps;
        match &mut state.hold {
            Some(hold) if hold.turn == self.id => {
                hold.step = step;
                Ok(false)
            }
            Some(hold) => bail!("{} is using the computer's apps right now. Do something else first, or try again in a minute.", hold.bot),
            None => {
                state.hold = Some(Hold { turn: self.id, bot: bot.to_owned(), step, permit: Permit::default(), acting: false, moved: 0, last_move: None, on_end: None });
                Ok(true)
            }
        }
    }

    /// Runs `on_end` when this hold ends, or at once when it already has and nobody else holds the
    /// desktop. It must not wait or use the [`Control`].
    pub fn guard(&self, on_end: Box<dyn FnOnce() + Send>) {
        let mut state = self.control.state();
        match &mut state.hold {
            Some(hold) if hold.turn == self.id => hold.on_end = Some(on_end),
            Some(_) => {}
            None => on_end(),
        }
    }

    /// How long until the mouse has rested; `since` is when the wait began.
    pub fn restless(&self, since: Instant, now: Instant) -> Option<Duration> {
        let moved = self.control.state().hold.as_ref().filter(|hold| hold.turn == self.id).and_then(|hold| hold.last_move);
        let still = now.saturating_duration_since(moved.unwrap_or(since));
        REST.checked_sub(still).filter(|left| !left.is_zero())
    }

    /// From here until [`Turn::acted`] the person's mouse movement counts as stepping in.
    pub fn act(&self) -> Result<Permit> {
        self.check()?;
        let mut state = self.control.state();
        let hold = state.hold.as_mut().filter(|hold| hold.turn == self.id);
        let Some(hold) = hold else { bail!("This step was stopped.") };
        (hold.acting, hold.moved) = (true, 0);
        hold.permit.over = Arc::default();
        Ok(hold.permit.clone())
    }

    /// Ends the step; the returned number lets [`Turn::release_step`] end the hold unless another step follows.
    pub fn acted(&self) -> Option<u64> {
        let mut state = self.control.state();
        let hold = state.hold.as_mut().filter(|hold| hold.turn == self.id)?;
        hold.acting = false;
        Some(hold.step)
    }

    pub fn release_step(control: &Control, step: u64) {
        control.release(|hold| hold.step == step && !hold.acting);
    }

    pub fn control(&self) -> &Arc<Control> {
        &self.control
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.control.release(|hold| hold.turn == self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTSIDE: PersonInput = PersonInput::Click { x: 1, y: 1, in_silas: false };

    fn setup() -> (Arc<Control>, Turn, Arc<AtomicBool>) {
        let control = Arc::new(Control::default());
        let turn = control.turn();
        assert!(turn.hold("Tally").unwrap());
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        turn.guard(Box::new(move || flag.store(true, Ordering::SeqCst)));
        (control, turn, ended)
    }

    #[test]
    fn one_bot_at_a_time_holds_the_desktop() {
        let (control, tally, ended) = setup();
        let nova = control.turn();
        assert!(nova.hold("Nova").unwrap_err().to_string().contains("Tally is using"));
        assert!(!tally.hold("Tally").unwrap(), "a second step keeps the hold");
        assert!(!ended.load(Ordering::SeqCst));
        drop(tally);
        assert!(ended.load(Ordering::SeqCst));
        assert!(nova.hold("Nova").unwrap());
    }

    #[test]
    fn taking_control_back_stops_the_step_and_lasts_until_the_next_message() {
        for input in [PersonInput::Escape, OUTSIDE, PersonInput::Key { in_silas: false }] {
            let (control, turn, ended) = setup();
            let permit = turn.act().unwrap();
            permit.check().unwrap();
            assert!(control.input(input, Instant::now()), "{input:?}");
            assert!(ended.load(Ordering::SeqCst));
            assert_eq!(permit.check().unwrap_err().to_string(), TAKEN_BACK);
            assert!(turn.hold("Tally").is_err() && turn.act().is_err());
            assert!(control.turn().hold("Nova").is_err(), "another turn doesn't get it either");

            control.person_wrote();
            assert!(turn.hold("Tally").is_err(), "the old turn has not read the message");
            turn.message_read();
            assert!(turn.hold("Tally").unwrap());
        }
    }

    #[test]
    fn a_message_sent_before_control_was_taken_back_allows_nothing() {
        let (control, turn, _) = setup();
        control.person_wrote();
        assert!(control.input(PersonInput::Escape, Instant::now()));
        turn.message_read();
        assert!(turn.check().is_err());
    }

    #[test]
    fn using_silas_itself_is_not_stepping_in_but_escape_always_is() {
        let (control, turn, _) = setup();
        let now = Instant::now();
        assert!(!control.input(PersonInput::Key { in_silas: true }, now));
        assert!(!control.input(PersonInput::Click { x: 0, y: 0, in_silas: true }, now));
        turn.check().unwrap();
        assert!(control.input(PersonInput::Escape, now));
        assert!(!control.input(PersonInput::Escape, now), "nobody holds the desktop any more");
    }

    #[test]
    fn moving_the_mouse_counts_only_while_the_bot_acts() {
        let (control, turn, _) = setup();
        let start = Instant::now();
        assert!(!control.input(PersonInput::Moved(900), start));
        assert_eq!(turn.restless(start, start + Duration::from_millis(100)), Some(Duration::from_millis(200)));
        assert!(turn.restless(start, start + Duration::from_millis(300)).is_none());
        turn.act().unwrap();
        assert!(!control.input(PersonInput::Moved(NUDGE - 1), start), "a knocked desk");
        assert!(control.input(PersonInput::Moved(1), start));
    }

    #[test]
    fn an_idle_hold_ends_unless_another_step_followed() {
        let (control, turn, ended) = setup();
        turn.act().unwrap();
        let first = turn.acted().unwrap();
        turn.hold("Tally").unwrap();
        Turn::release_step(&control, first);
        assert!(!ended.load(Ordering::SeqCst));
        turn.act().unwrap();
        let second = turn.acted().unwrap();
        Turn::release_step(&control, second);
        assert!(ended.load(Ordering::SeqCst));
        turn.check().unwrap();
        assert!(turn.hold("Tally").unwrap(), "letting go by itself blocks nothing");
    }
}
