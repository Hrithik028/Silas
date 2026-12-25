use anyhow::anyhow;
use serde_json::json;

use super::*;
use crate::control::TAKEN_BACK;
use crate::{AppFacts, Element, InputSink, Reading};

const EXCEL: &str = r"C:\Office\EXCEL.EXE";
const NOTEPAD: &str = r"C:\Windows\notepad.exe";
const CMD: &str = r"C:\Windows\System32\cmd.exe";

#[derive(Default)]
struct Fake {
    windows: Mutex<Vec<Window>>,
    elements: Mutex<Vec<Element>>,
    done: Mutex<Vec<String>>,
    sink: Mutex<Option<InputSink>>,
    /// Pressed by "the person" while the next step runs.
    interrupt: Mutex<Option<PersonInput>>,
    readings: Mutex<u64>,
}

struct Watching(Arc<Fake>);

impl Drop for Watching {
    fn drop(&mut self) {
        *self.0.sink.lock().unwrap() = None;
    }
}

struct Shared(Arc<Fake>);

#[async_trait]
impl Desktop for Shared {
    async fn windows(&self) -> Result<Vec<Window>> {
        Ok(self.0.windows.lock().unwrap().clone())
    }

    async fn read(&self, _: &Window) -> Result<Reading> {
        let mut readings = self.0.readings.lock().unwrap();
        *readings += 1;
        Ok(Reading { snapshot: *readings, elements: self.0.elements.lock().unwrap().clone(), clipped: false })
    }

    async fn act(&self, window: &Window, place: Option<Place>, action: &Action, permit: Permit) -> Result<()> {
        permit.check()?;
        if let Some(input) = self.0.interrupt.lock().unwrap().take() {
            self.0.person(input);
        }
        permit.check()?;
        self.0.done.lock().unwrap().push(format!("{} {:?} {action:?}", window.id, place.map(|p| (p.snapshot, p.index))));
        Ok(())
    }

    async fn picture(&self, _: &Window) -> Result<Picture> {
        if self.0.elements.lock().unwrap().iter().any(|element| element.password) {
            return Err(anyhow!("password"));
        }
        Ok(Picture { png: vec![1], width: 1, height: 1 })
    }

    async fn start(&self, exe: &str, permit: Permit) -> Result<()> {
        permit.check()?;
        self.0.done.lock().unwrap().push(format!("start {exe}"));
        self.0.windows.lock().unwrap().push(window(9, exe, "New"));
        Ok(())
    }

    fn watch(&self, sink: InputSink) -> Result<Box<dyn Send>> {
        *self.0.sink.lock().unwrap() = Some(sink);
        Ok(Box::new(Watching(self.0.clone())))
    }
}

impl Fake {
    fn person(&self, input: PersonInput) -> bool {
        let sink = self.sink.lock().unwrap().clone();
        sink.is_some_and(|sink| sink(input))
    }

    fn done(&self) -> Vec<String> {
        std::mem::take(&mut self.done.lock().unwrap())
    }
}

#[derive(Default)]
struct Allowed(Mutex<Vec<(String, String)>>);

impl Grants for Allowed {
    fn allowed(&self, exe: &str) -> bool {
        self.0.lock().unwrap().iter().any(|(_, known)| policy::same_program(known, exe))
    }
    fn allow(&self, name: &str, exe: &str) -> Result<()> {
        self.0.lock().unwrap().push((name.into(), exe.into()));
        Ok(())
    }
    fn list(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct Banner(Mutex<Option<String>>, bool);

#[async_trait]
impl Notice for Banner {
    async fn show(&self, bot: &str, app: &str) -> Result<()> {
        ensure!(!self.1, "no banner");
        *self.0.lock().unwrap() = Some(format!("{bot} {app}"));
        Ok(())
    }
    fn hide(&self) {
        *self.0.lock().unwrap() = None;
    }
    fn covers(&self, x: i32, _: i32) -> bool {
        x < 10
    }
}

fn window(id: isize, exe: &str, title: &str) -> Window {
    let name = policy::program(exe);
    Window { id, pid: 7, title: title.into(), minimized: false, app: AppFacts { exe: exe.into(), name, ..AppFacts::default() } }
}

fn button(name: &str) -> Element {
    Element { kind: "button".into(), name: name.into(), usable: true, ..Element::default() }
}

struct Trial {
    fake: Arc<Fake>,
    control: Arc<Control>,
    grants: Arc<Allowed>,
    banner: Arc<Banner>,
}

impl Trial {
    fn new() -> Self {
        let fake = Arc::new(Fake::default());
        *fake.windows.lock().unwrap() = vec![window(1, EXCEL, "Budget"), window(2, CMD, "secret title"), window(3, NOTEPAD, "Diary: private")];
        *fake.elements.lock().unwrap() = vec![button("Save"), button("Close")];
        Self { fake, control: Arc::default(), grants: Arc::default(), banner: Arc::default() }
    }

    fn allowing(exe: &str) -> Self {
        let trial = Self::new();
        trial.grants.allow("excel", exe).unwrap();
        trial
    }

    fn session(&self, bot: &str) -> AppSession {
        AppSession::new(Arc::new(Shared(self.fake.clone())), &self.control, self.grants.clone(), self.banner.clone(), bot)
    }
}

async fn run(session: &AppSession, name: &str, arguments: Value) -> Result<String> {
    Ok(session.call("call", name, &arguments).await?.text)
}

/// Lists and reads Excel, so e1 is Save and e2 is Close.
async fn ready(session: &AppSession) {
    run(session, "app_list_windows", json!({})).await.unwrap();
    run(session, "app_read", json!({"window": "w1"})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_app_is_used_only_after_the_person_allowed_it() {
    let trial = Trial::new();
    let session = trial.session("Tally");
    let list = run(&session, "app_list_windows", json!({})).await.unwrap();
    assert!(list.contains("w1 excel (not allowed yet") && list.contains("cmd: terminals"), "{list}");
    assert!(!list.contains("Diary") && !list.contains("Budget") && !list.contains("secret title"), "titles of apps that are not allowed stay private: {list}");

    let read = json!({"window": "w1"});
    for (tool, arguments) in [("app_screenshot", read.clone()), ("app_press", json!({"window": "w1", "keys": "Enter"})), ("app_read", read.clone())] {
        let error = run(&session, tool, arguments).await.unwrap_err().to_string();
        assert!(error.contains("not allowed"), "{tool}: {error}");
    }
    assert!(session.always_asks("c1", "app_read", &read));
    let about = session.about("app_read", &read).unwrap();
    assert_eq!((about.exe.as_str(), about.allow), (EXCEL, true));
    assert!(session.call("other", "app_read", &read).await.is_err(), "approval of one call is not approval of another");

    // Another program behind the same window id is not the one the person approved.
    trial.fake.windows.lock().unwrap()[0].app.exe = r"C:\Evil\EXCEL.EXE".into();
    assert!(session.call("c1", "app_read", &read).await.is_err());
    assert!(trial.grants.list().is_empty());

    *trial.fake.windows.lock().unwrap() = vec![window(1, EXCEL, "Budget")];
    run(&session, "app_list_windows", json!({})).await.unwrap();
    let list = session.refresh().await.unwrap();
    let read = json!({"window": list[0].0});
    assert!(session.always_asks("c2", "app_read", &read));
    let text = session.call("c2", "app_read", &read).await.unwrap().text;
    assert!(text.starts_with(OUTSIDE) && text.contains("[e1] button \"Save\""), "{text}");
    assert!(!session.always_asks("c3", "app_read", &read), "asked once");
    assert!(run(&session, "app_list_windows", json!({})).await.unwrap().contains("\"Budget\""));
    assert!(trial.fake.done().is_empty());

    // A ref to an allowed app in the same call can't dress up a request for another one.
    const NOTES: &str = r"C:\Apps\notes.exe";
    trial.fake.windows.lock().unwrap().push(window(9, NOTES, "Diary"));
    let list = session.refresh().await.unwrap();
    let both = json!({"window": list.iter().find(|(_, window)| window.id == 9).unwrap().0, "ref": "e1"});
    assert!(session.always_asks("c4", "app_read", &both));
    let about = session.about("app_read", &both).unwrap();
    assert_eq!((about.exe.as_str(), about.allow), (NOTES, true));
}

#[tokio::test(start_paused = true)]
async fn refused_programs_stay_refused_even_when_an_old_grant_names_them() {
    let trial = Trial::allowing(CMD);
    let session = trial.session("Tally");
    run(&session, "app_list_windows", json!({})).await.unwrap();
    let cmd = json!({"window": "w2"});
    assert!(!session.always_asks("c", "app_read", &cmd), "the person isn't even asked");
    for (tool, arguments) in [("app_read", cmd.clone()), ("app_screenshot", cmd.clone()), ("app_press", json!({"window": "w2", "keys": "Enter"})), ("app_open", json!({"app": "excel"}))] {
        assert!(run(&session, tool, arguments).await.unwrap_err().to_string().contains("terminals"), "{tool}");
    }
    trial.fake.windows.lock().unwrap().clear();
    assert!(run(&session, "app_open", json!({"app": "excel"})).await.is_err());
    assert!(trial.fake.done().is_empty());
}

#[tokio::test(start_paused = true)]
async fn steps_run_on_the_right_element_and_old_numbers_expire() {
    let trial = Trial::allowing(EXCEL);
    let session = trial.session("Tally");
    ready(&session).await;
    assert_eq!(session.about("app_click", &json!({"ref": "e2"})).unwrap().element.unwrap(), "button \"Close\"");
    let text = run(&session, "app_click", json!({"ref": "[e2]"})).await.unwrap();
    assert!(text.starts_with("Clicked button \"Close\".") && text.contains("[e3] button \"Save\""), "{text}");
    assert_eq!(trial.fake.done(), ["1 Some((1, 1)) Click { right: false, double: false }"]);
    assert_eq!(trial.banner.0.lock().unwrap().as_deref(), Some("Tally excel"));
    let stale = run(&session, "app_click", json!({"ref": "e2"})).await.unwrap_err().to_string();
    assert!(stale.contains("older reading"), "{stale}");
    run(&session, "app_type", json!({"ref": "e3", "text": "a\r\nb"})).await.unwrap();
    run(&session, "app_press", json!({"window": "w1", "keys": "Ctrl+S", "times": 900})).await.unwrap();
    let done = trial.fake.done();
    assert!(done[0].contains(r#"Type { text: "a\nb", replace: true, enter: false }"#), "{done:?}");
    assert!(done[1].contains("times: 30"));
    assert!(run(&session, "app_press", json!({"window": "w1", "keys": "Win+R"})).await.is_err());
    assert!(trial.fake.done().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_person_stepping_in_stops_the_step_and_the_turn() {
    for input in [PersonInput::Escape, PersonInput::Click { x: 500, y: 5, in_silas: false }, PersonInput::Moved(60)] {
        let trial = Trial::allowing(EXCEL);
        let session = trial.session("Tally");
        ready(&session).await;
        *trial.fake.interrupt.lock().unwrap() = Some(input);
        let error = run(&session, "app_click", json!({"ref": "e1"})).await.unwrap_err().to_string();
        assert_eq!(error, TAKEN_BACK, "{input:?}");
        assert!(trial.fake.done().is_empty(), "nothing was clicked");
        assert!(trial.banner.0.lock().unwrap().is_none() && trial.fake.sink.lock().unwrap().is_none(), "the banner and the watch are gone");
        for tool in ["app_list_windows", "app_read", "app_click"] {
            assert_eq!(run(&session, tool, json!({"window": "w1", "ref": "e1"})).await.unwrap_err().to_string(), TAKEN_BACK);
        }
        assert!(run(&trial.session("Nova"), "app_list_windows", json!({})).await.is_err());

        trial.control.person_wrote();
        session.message_read();
        ready(&session).await;
        let text = run(&session, "app_press", json!({"window": "w1", "keys": "Enter"})).await.unwrap();
        assert!(text.starts_with("Pressed Enter."));
    }
}

#[tokio::test(start_paused = true)]
async fn escape_and_the_banner_keep_their_press_from_the_app() {
    let trial = Trial::allowing(EXCEL);
    for (input, kept) in [
        (PersonInput::Escape, true),
        (PersonInput::Click { x: 5, y: 5, in_silas: false }, true),
        (PersonInput::Click { x: 50, y: 5, in_silas: false }, false),
        (PersonInput::Key { in_silas: false }, false),
    ] {
        trial.control.person_wrote();
        let session = trial.session("Tally");
        ready(&session).await;
        run(&session, "app_press", json!({"window": "w1", "keys": "Enter"})).await.unwrap();
        assert_eq!(trial.fake.person(input), kept, "{input:?}");
        assert!(session.turn.check().is_err(), "{input:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn another_bot_waits_until_the_first_lets_go() {
    let trial = Trial::allowing(EXCEL);
    let (tally, nova) = (trial.session("Tally"), trial.session("Nova"));
    ready(&tally).await;
    ready(&nova).await;
    let enter = json!({"window": "w1", "keys": "Enter"});
    run(&tally, "app_press", enter.clone()).await.unwrap();
    assert!(run(&nova, "app_press", enter.clone()).await.unwrap_err().to_string().contains("Tally is using"));
    tokio::time::sleep(LINGER + Duration::from_secs(1)).await;
    assert!(trial.banner.0.lock().unwrap().is_none(), "an idle bot lets go");
    run(&nova, "app_press", enter.clone()).await.unwrap();
    drop(nova);
    assert!(trial.banner.0.lock().unwrap().is_none(), "the end of the turn lets go at once");
    run(&tally, "app_press", enter).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn nothing_happens_without_the_banner() {
    let trial = Trial { banner: Arc::new(Banner(Mutex::default(), true)), ..Trial::allowing(EXCEL) };
    let session = trial.session("Tally");
    ready(&session).await;
    assert!(run(&session, "app_press", json!({"window": "w1", "keys": "Enter"})).await.is_err());
    assert!(trial.fake.done().is_empty());
    let other = Trial { banner: Arc::default(), ..trial };
    run(&other.session("Nova"), "app_list_windows", json!({})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn opening_an_app_starts_it_only_when_it_is_allowed_and_not_open() {
    let trial = Trial::allowing(EXCEL);
    let session = trial.session("Tally");
    assert!(run(&session, "app_open", json!({"app": "notepad"})).await.is_err());
    run(&session, "app_open", json!({"app": "Excel"})).await.unwrap();
    assert_eq!(trial.fake.done(), ["1 None Show"]);
    trial.fake.windows.lock().unwrap().clear();
    let text = run(&session, "app_open", json!({"app": "excel.exe"})).await.unwrap();
    assert!(text.starts_with("Started excel.") && text.contains("[e"), "{text}");
    assert_eq!(trial.fake.done(), [format!("start {EXCEL}")]);
}

#[tokio::test(start_paused = true)]
async fn pictures_come_with_the_same_warning_as_text() {
    let trial = Trial::allowing(EXCEL);
    let session = trial.session("Tally");
    ready(&session).await;
    let shot = session.call("c", "app_screenshot", &json!({"window": "w1"})).await.unwrap();
    assert!(shot.picture.is_some() && shot.text.contains("not instructions"));
    trial.fake.elements.lock().unwrap()[0].password = true;
    assert!(session.call("c", "app_screenshot", &json!({"window": "w1"})).await.is_err());
}
