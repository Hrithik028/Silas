use std::sync::Mutex;

use super::*;

type Responder = Box<dyn Fn(&str, &Value) -> Value + Send + Sync>;

struct FakeDriver {
    url: Mutex<String>,
    respond: Responder,
    log: Mutex<Vec<String>>,
}

impl FakeDriver {
    fn new(respond: impl Fn(&str, &Value) -> Value + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { url: Mutex::new("https://shop.example/cart".into()), respond: Box::new(respond), log: Mutex::default() })
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn tool_call(script: &str) -> Option<(String, Value)> {
    let call = script.rsplit_once("\nreturn silasTool(")?.1.strip_suffix(");\n})()")?;
    let (name, args) = call.split_once(", ")?;
    Some((serde_json::from_str(name).ok()?, serde_json::from_str(args).ok()?))
}

#[async_trait]
impl PageDriver for FakeDriver {
    async fn eval(&self, script: &str) -> Result<Value> {
        if script == "document.readyState" {
            return Ok(json!("complete"));
        }
        let (name, args) = tool_call(script).expect("a page tool script");
        self.log.lock().unwrap().push(format!("{name} {args}"));
        let mut reply = (self.respond)(&name, &args);
        if reply.get("page").is_none() {
            reply["page"] = json!({"title": "Cart", "url": self.url.lock().unwrap().clone()});
        }
        Ok(reply)
    }
    async fn navigate(&self, url: &str) -> Result<()> {
        self.log.lock().unwrap().push(format!("navigate {url}"));
        *self.url.lock().unwrap() = url.to_owned();
        Ok(())
    }
    async fn current_url(&self) -> Result<String> {
        Ok(self.url.lock().unwrap().clone())
    }
    async fn go_back(&self) -> Result<()> {
        self.log.lock().unwrap().push("back".into());
        Ok(())
    }
    async fn go_forward(&self) -> Result<()> {
        Ok(())
    }
    async fn reload(&self) -> Result<()> {
        Ok(())
    }
}

fn tools(driver: Arc<FakeDriver>) -> (BrowserTools, Arc<Control>) {
    let control = Arc::new(Control::new());
    let logins: LoginLookup = Arc::new(|host: &str| {
        vault::serves("shop.example", host).then(|| Login { site: "shop.example".into(), user: "me@example.test".into(), password: "hunter2-secret".into() })
    });
    (BrowserTools::with_logins(driver, control.clone(), logins), control)
}

fn call(name: &str, arguments: Value) -> ToolCall {
    ToolCall { id: "1".into(), name: name.into(), arguments }
}

#[tokio::test]
async fn tools_dispatch_to_page_scripts_and_report_the_page() {
    let driver = FakeDriver::new(|name, _| match name {
        "snapshot" => json!({"lines": ["# Cart", "[e1] button \"Continue shopping\""]}),
        "click" => json!({"line": "[e1] button \"Continue shopping\""}),
        "find" => json!({"matches": ["[e1] button \"Continue shopping\""], "total": 3}),
        _ => json!({}),
    });
    let (tools, _) = tools(driver.clone());
    let snapshot = tools.call(&call("browser_snapshot", json!({}))).await.unwrap();
    assert_eq!(snapshot, "Title: Cart\nURL: https://shop.example/cart\n\n# Cart\n[e1] button \"Continue shopping\"");
    let clicked = tools.call(&call("browser_click", json!({"ref": "[e1]"}))).await.unwrap();
    assert_eq!(clicked, "Clicked [e1] button \"Continue shopping\".");
    let found = tools.call(&call("browser_find", json!({"text": "shop"}))).await.unwrap();
    assert!(found.ends_with("[2 more matches not shown.]"));
    assert!(driver.log().contains(&r#"click {"ref":"e1","sensitive":false}"#.to_owned()));
    assert!(tools.call(&call("browser_fly", json!({}))).await.is_err());
    assert_eq!(specs().iter().filter(|s| s.risk == Risk::Risky).map(|s| s.name.as_str()).collect::<Vec<_>>(), ["browser_click_sensitive", "browser_sign_in", "browser_sign_up"]);
}

#[tokio::test]
async fn nothing_happens_while_the_user_has_control() {
    let driver = FakeDriver::new(|_, _| json!({}));
    let (tools, control) = tools(driver.clone());
    control.take_over();
    for (name, args) in [("browser_open", json!({"url": "https://example.org"})), ("browser_click", json!({"ref": "e1"})), ("browser_sign_in", json!({}))] {
        assert_eq!(tools.call(&call(name, args)).await.unwrap(), USER_HAS_CONTROL);
    }
    assert!(driver.log().is_empty());
    control.hand_back();
    tools.call(&call("browser_open", json!({"url": "https://example.org"}))).await.unwrap();
    assert_eq!(driver.log()[0], "navigate https://example.org/");
    assert!(!control.state().bot_busy);
}

#[tokio::test]
async fn sensitive_clicks_are_refused_and_name_the_risky_tool() {
    let driver = FakeDriver::new(|name, args| match (name, args["sensitive"].as_bool()) {
        ("click", Some(false)) => json!({"refused": "its label looks like \"pay\"", "line": "[e4] button \"Pay now\""}),
        ("click", Some(true)) => json!({"line": "[e4] button \"Pay now\""}),
        _ => json!({}),
    });
    let (tools, _) = tools(driver.clone());
    let refused = tools.call(&call("browser_click", json!({"ref": "e4"}))).await.unwrap();
    assert!(refused.starts_with("Did not click [e4] button \"Pay now\": its label looks like \"pay\""), "{refused}");
    assert!(refused.contains("browser_click_sensitive with ref e4"));
    let clicked = tools.call(&call("browser_click_sensitive", json!({"ref": 4}))).await.unwrap();
    assert_eq!(clicked, "Clicked [e4] button \"Pay now\".");
}

#[tokio::test]
async fn only_web_addresses_open() {
    let driver = FakeDriver::new(|_, _| json!({"lines": []}));
    let (tools, _) = tools(driver.clone());
    for bad in ["file:///etc/passwd", "javascript:alert(1)", "chrome://settings", "data:text/html,hi", "https://user:pw@example.org/", "ftp://example.org"] {
        assert!(tools.call(&call("browser_open", json!({"url": bad}))).await.is_err(), "{bad}");
    }
    assert!(driver.log().is_empty());
    assert_eq!(web_url("example.org/jobs").unwrap().as_str(), "https://example.org/jobs");
    assert_eq!(web_url("http://127.0.0.1:8080/").unwrap().as_str(), "http://127.0.0.1:8080/");
}

#[tokio::test]
async fn the_saved_password_never_appears_in_results() {
    let driver = FakeDriver::new(|name, args| match name {
        "sign_in" => {
            assert_eq!(args["password"], "hunter2-secret");
            json!({"user": true, "password": true, "submit": "[e9] button \"Sign in\""})
        }
        "read" => json!({"text": "Your password is hunter2-secret"}),
        "snapshot" => json!({"lines": ["Welcome hunter2-secret"], "attention": "sign_in"}),
        "click" => json!({"error": "Element hunter2-secret is gone"}),
        _ => json!({}),
    });
    let (tools, _) = tools(driver.clone());
    let filled = tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert_eq!(filled, "Filled the user name and password for shop.example. To continue, press [e9] button \"Sign in\" with browser_click.");
    for (name, args) in [("browser_read", json!({})), ("browser_snapshot", json!({}))] {
        let output = tools.call(&call(name, args)).await.unwrap();
        assert!(!output.contains("hunter2") && output.contains(HIDDEN), "{output}");
    }
    let error = tools.call(&call("browser_click", json!({"ref": "e1"}))).await.unwrap_err().to_string();
    assert!(!error.contains("hunter2"));

    *driver.url.lock().unwrap() = "https://elsewhere.example/login".into();
    let none = tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(none.starts_with("No login is saved for elsewhere.example."));
}

#[tokio::test]
async fn a_login_used_once_fills_only_its_site_and_is_then_forgotten() {
    let driver = FakeDriver::new(|name, args| match name {
        "sign_in" => json!({"user": true, "password": args["user"] == "once@example.test", "submit": null}),
        "read" => json!({"text": "typed-once-secret"}),
        _ => json!({}),
    });
    let (tools, _) = tools(driver.clone());
    let login = || Login { site: "elsewhere.example".into(), user: "once@example.test".into(), password: "typed-once-secret".into() };
    tools.use_login_once(login());
    assert!(tools.has_login_once("www.elsewhere.example") && !tools.has_login_once("shop.example"));

    tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(driver.log().last().unwrap().contains("me@example.test"), "another site gets its own login");
    assert!(tools.has_login_once("elsewhere.example"));

    *driver.url.lock().unwrap() = "https://elsewhere.example/login".into();
    let filled = tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(filled.starts_with("Filled the user name and password for elsewhere.example."), "{filled}");
    assert!(!tools.has_login_once("elsewhere.example"));
    assert!(tools.call(&call("browser_read", json!({}))).await.unwrap().contains(HIDDEN));
}

#[tokio::test]
async fn a_login_used_once_waits_for_a_password_field_on_the_next_page() {
    let driver = FakeDriver::new(|name, _| match name {
        "sign_in" => json!({"user": true, "password": false, "submit": null}),
        _ => json!({}),
    });
    let (tools, _) = tools(driver);
    tools.use_login_once(Login { site: "shop.example".into(), user: "once@example.test".into(), password: "typed-once-secret".into() });
    tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(tools.has_login_once("shop.example"));
}

#[tokio::test]
async fn captchas_and_sign_in_walls_are_noted() {
    let driver = FakeDriver::new(|name, _| match name {
        "snapshot" => json!({"lines": ["Verify you are human"], "attention": "captcha"}),
        _ => json!({"position": "Scrolled the page down.", "attention": "sign_in"}),
    });
    let (tools, _) = tools(driver);
    assert!(tools.call(&call("browser_snapshot", json!({}))).await.unwrap().ends_with(CAPTCHA_NOTE));
    assert!(tools.call(&call("browser_scroll", json!({"direction": "down"}))).await.unwrap().ends_with(SIGN_IN_NOTE));
}

#[tokio::test]
async fn snapshots_and_outputs_are_bounded() {
    let driver = FakeDriver::new(|name, _| match name {
        "snapshot" => json!({"lines": vec!["x".repeat(100); 1000], "attention": "captcha"}),
        _ => json!({"text": "é".repeat(20_000)}),
    });
    let (tools, _) = tools(driver);
    let snapshot = tools.call(&call("browser_snapshot", json!({}))).await.unwrap();
    assert!(snapshot.len() <= OUTPUT_LIMIT && snapshot.ends_with(CAPTCHA_NOTE));
    assert!(snapshot.contains("[Part 1 of "));
    let read = tools.call(&call("browser_read", json!({"ref": "e2"}))).await.unwrap();
    assert!(read.len() <= OUTPUT_LIMIT && read.contains("[Part 1 of 4."));
}

fn code_page(name: &str, args: &Value) -> Value {
    match name {
        "sign_in" => json!({"user": false, "password": false, "otp": true, "submit": null}),
        "code_field" => json!({"otp": true}),
        "fill_code" => {
            assert_eq!(args["code"], "246810");
            json!({"filled": true, "submit": "[e3] button \"Verify\""})
        }
        "snapshot" => json!({"lines": ["[e2] textbox \"Code\" = \"246810\""]}),
        _ => json!({}),
    }
}

#[tokio::test]
async fn one_time_codes_are_filled_from_the_lookup_and_never_shown() {
    let driver = FakeDriver::new(code_page);
    let (tools, _) = tools(driver.clone());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let tools = tools.with_totp(Arc::new(move |host: &str| {
        seen.lock().unwrap().push(host.to_owned());
        Some("246810".to_owned())
    }));
    let filled = tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert_eq!(filled, "Filled a one-time code. To continue, press [e3] button \"Verify\" with browser_click.");
    assert_eq!(*asked.lock().unwrap(), ["shop.example"]);
    assert_eq!(driver.log()[1], r#"fill_code {"code":"246810","site":"shop.example"}"#);
    let snapshot = tools.call(&call("browser_snapshot", json!({}))).await.unwrap();
    assert!(!snapshot.contains("246810") && snapshot.contains(HIDDEN), "{snapshot}");

    *driver.url.lock().unwrap() = "https://elsewhere.example/2fa".into();
    let without_login = tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(without_login.starts_with("Filled a one-time code."), "{without_login}");
    assert_eq!(asked.lock().unwrap().last().unwrap(), "elsewhere.example");
}

#[tokio::test]
async fn without_a_granted_code_the_user_is_asked() {
    let driver = FakeDriver::new(code_page);
    let (refused, _) = tools(driver.clone());
    let refused = refused.with_totp(Arc::new(|_: &str| None));
    let text = refused.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(text.starts_with("The page asks for a one-time code and none is available to you."), "{text}");
    assert!(!driver.log().iter().any(|line| line.starts_with("fill_code")));

    let driver = FakeDriver::new(code_page);
    let (plain, _) = tools(driver.clone());
    *driver.url.lock().unwrap() = "https://elsewhere.example/2fa".into();
    let text = plain.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert!(text.starts_with("No login is saved for elsewhere.example."), "{text}");
    assert!(driver.log().is_empty());
}

#[tokio::test]
async fn a_code_field_beside_the_login_is_filled_in_the_same_step() {
    let driver = FakeDriver::new(|name, args| match name {
        "sign_in" => json!({"user": true, "password": true, "otp": true, "submit": "[e9] button \"Sign in\""}),
        _ => code_page(name, args),
    });
    let (tools, _) = tools(driver.clone());
    let tools = tools.with_totp(Arc::new(|_: &str| Some("246810".to_owned())));
    let filled = tools.call(&call("browser_sign_in", json!({}))).await.unwrap();
    assert_eq!(
        filled,
        "Filled the user name and password for shop.example. Filled a one-time code. To continue, press [e3] button \"Verify\" with browser_click."
    );
}

#[tokio::test]
async fn sign_up_saves_a_new_login_for_this_site_and_never_shows_its_password() {
    let driver = FakeDriver::new(|name, args| match name {
        "sign_up" => {
            assert_eq!((args["site"].as_str(), args["user"].as_str()), (Some("shop.example"), Some("me@example.test")));
            assert_eq!(args["password"], "Generated-9!secret");
            json!({"user": true, "passwords": 2, "submit": "[e4] button \"Create account\""})
        }
        "read" => json!({"text": "Confirm Generated-9!secret"}),
        _ => json!({}),
    });
    let made = Arc::new(Mutex::new(Vec::new()));
    let seen = made.clone();
    let sign_up: SignUp = Arc::new(move |host: &str, email: Option<&str>| {
        seen.lock().unwrap().push((host.to_owned(), email.map(str::to_owned)));
        Ok(Login { site: "shop.example".into(), user: email.unwrap_or("me@example.test").into(), password: "Generated-9!secret".into() })
    });
    let (tools, _) = tools(driver.clone());
    let tools = tools.with_sign_up(sign_up);

    let reply = tools.call(&call("browser_sign_up", json!({}))).await.unwrap();
    assert_eq!(
        reply,
        "Saved a new login for shop.example to the vault as me@example.test, with a new password in 2 field(s). Filled the email or user name field where it was empty. Fill the rest of the form, then press [e4] button \"Create account\" with browser_click_sensitive."
    );
    assert_eq!(made.lock().unwrap().as_slice(), [("shop.example".to_owned(), None)]);
    let read = tools.call(&call("browser_read", json!({}))).await.unwrap();
    assert!(!read.contains("Generated-9") && read.contains(HIDDEN), "{read}");

    let (plain, _) = self::tools(driver);
    assert!(plain.call(&call("browser_sign_up", json!({}))).await.is_err());
}

/// A login whose click leads to a page that waits for an approval, which comes after `after` looks at it (never when `None`).
fn approval_site(after: Option<usize>) -> Arc<FakeDriver> {
    let looks = Mutex::new(0);
    FakeDriver::new(move |name, _| {
        let waiting = json!({"title": "LinkedIn App Challenge", "url": "https://shop.example/checkpoint/challengesV2/abc"});
        match name {
            "click" => json!({"line": "[e9] button \"Sign in\""}),
            "state" => {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                if after.is_some_and(|after| *looks > after) {
                    json!({"page": {"title": "Feed", "url": "https://shop.example/feed", "ready": "complete"}})
                } else {
                    json!({"attention": "approval", "page": waiting})
                }
            }
            "snapshot" if after.is_some_and(|after| *looks.lock().unwrap() > after) => {
                json!({"lines": ["Your feed"], "page": {"title": "Feed", "url": "https://shop.example/feed"}})
            }
            "snapshot" => json!({"lines": ["Check your LinkedIn app"], "attention": "approval", "page": waiting}),
            _ => json!({}),
        }
    })
}

fn asking(driver: Arc<FakeDriver>) -> (BrowserTools, Arc<Control>, Arc<Mutex<Vec<String>>>) {
    let (tools, control) = tools(driver);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    (tools.with_ask_approval(Arc::new(move |host: &str| seen.lock().unwrap().push(host.to_owned()))), control, asked)
}

#[tokio::test(start_paused = true)]
async fn a_sign_in_the_person_approves_on_their_phone_is_waited_for() {
    let driver = approval_site(Some(30));
    let (tools, _, asked) = asking(driver.clone());
    let text = tools.call(&call("browser_click", json!({"ref": "e9"}))).await.unwrap();
    assert!(text.contains("the page has moved on") && text.ends_with("Your feed"), "{text}");
    assert_eq!(*asked.lock().unwrap(), ["shop.example"], "the person is told once");
    assert!(!driver.log().iter().any(|line| line.starts_with("navigate")));
}

#[tokio::test(start_paused = true)]
async fn an_approval_that_never_comes_is_reported_and_the_bot_can_go_on() {
    let driver = approval_site(None);
    let (tools, _, asked) = asking(driver.clone());
    let started = tokio::time::Instant::now();
    let text = tools.call(&call("browser_click", json!({"ref": "e9"}))).await.unwrap();
    assert!(text.starts_with(SIGN_IN_NOT_FINISHED) && text.contains("Do not sign in to shop.example again"), "{text}");
    assert!(started.elapsed() >= APPROVAL_WAIT);

    let again = tokio::time::Instant::now();
    let text = tools.call(&call("browser_snapshot", json!({}))).await.unwrap();
    assert!(text.ends_with(APPROVAL_NOTE), "{text}");
    assert!(again.elapsed() < Duration::from_secs(5), "the same page is not waited for twice");
    assert_eq!(asked.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn taking_over_the_browser_ends_the_wait() {
    let (tools, control, _) = asking(approval_site(None));
    let take_over = async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        control.take_over();
    };
    let click = call("browser_click", json!({"ref": "e9"}));
    let (text, ()) = tokio::join!(tools.call(&click), take_over);
    assert_eq!(text.unwrap(), USER_HAS_CONTROL);
}
