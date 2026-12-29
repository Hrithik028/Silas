//! The parts of Cloudflare's API that put static files online: https://developers.cloudflare.com/workers/static-assets/direct-upload/
//! The `workers.dev` address and `_headers` calls follow Cloudflare's own Wrangler 4.177.
use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use reqwest::multipart::{Form, Part};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const API: &str = "https://api.cloudflare.com/client/v4";
const COMPATIBILITY_DATE: &str = "2026-12-01";
const MOST_ANSWER: usize = 8 * 1024 * 1024;
const NO_ACCESS: [i64; 4] = [6003, 9109, 10000, 10001];
/// Both a missing Worker and an account without a `workers.dev` address.
const NOT_FOUND: i64 = 10007;
const NAME_TAKEN: i64 = 10031;

/// Security invariant: the pages have no scripts, and the browser refuses any that would slip in.
const HEADERS: &str = "/*
  Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'
  Referrer-Policy: no-referrer
  X-Content-Type-Options: nosniff
  X-Robots-Tag: noindex, nofollow, noarchive
";

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token is wrong, was deleted or may not do this.
    Token,
    NotFound,
    NameTaken,
    Other(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token => f.write_str("Cloudflare doesn't accept the token. Make a new one and paste it under Settings > Connectors > Page links."),
            Self::NotFound => f.write_str("Cloudflare can't find that."),
            Self::NameTaken => f.write_str("That address is taken. Try another one."),
            Self::Other(why) => write!(f, "Cloudflare: {why}"),
        }
    }
}

impl std::error::Error for Refusal {}

#[derive(Deserialize)]
struct Answer {
    success: bool,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    errors: Option<Vec<Problem>>,
}

#[derive(Deserialize)]
struct Problem {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
}

/// A page at `/<slug>`.
pub struct File<'a> {
    pub slug: &'a str,
    pub html: &'a str,
}

pub fn is_refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>() == Some(&Refusal::Token)
}

fn hash(html: &str) -> String {
    let digest = Sha256::digest(format!("{}html", BASE64_STANDARD.encode(html)));
    digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

impl Client {
    pub fn new(base: &str, token: &str) -> Result<Self> {
        let http = silas_ai::http::service_client(base, Duration::from_secs(15), Duration::from_secs(60))?;
        Ok(Self { http, base: base.trim_end_matches('/').to_owned(), token: token.to_owned() })
    }

    async fn send(&self, method: Method, path: &str, token: &str, fill: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Result<Value> {
        let request = fill(self.http.request(method, format!("{}{path}", self.base)).bearer_auth(token));
        let response = request.send().await.map_err(reqwest::Error::without_url).context("Silas can't reach Cloudflare.")?;
        let status = response.status();
        let body = silas_ai::http::read_limited(response, MOST_ANSWER, "Cloudflare sent an answer that is too long.").await?;
        if body.is_empty() && status.is_success() {
            return Ok(Value::Null);
        }
        let Ok(answer) = serde_json::from_slice::<Answer>(&body) else {
            return Err(Refusal::Other(format!("The request failed ({status}).")).into());
        };
        if answer.success {
            return Ok(answer.result);
        }
        let problems = answer.errors.unwrap_or_default();
        let has = |codes: &[i64]| problems.iter().any(|p| codes.contains(&p.code));
        Err(if has(&NO_ACCESS) || status.as_u16() == 401 {
            Refusal::Token
        } else if has(&[NOT_FOUND]) {
            Refusal::NotFound
        } else if has(&[NAME_TAKEN]) {
            Refusal::NameTaken
        } else {
            Refusal::Other(problems.into_iter().map(|p| p.message).find(|m| !m.is_empty()).unwrap_or_else(|| format!("The request failed ({status}).")))
        }
        .into())
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        self.send(method, path, &self.token, |request| match body {
            Some(body) => request.json(&body),
            None => request,
        })
        .await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>> {
        serde_json::from_value(self.call(Method::GET, "/accounts?per_page=50", None).await?).context("Cloudflare sent an answer Silas can't read.")
    }

    /// The account's name under `workers.dev`, which a new account doesn't have yet.
    pub async fn address(&self, account: &str) -> Result<Option<String>> {
        match self.call(Method::GET, &format!("/accounts/{account}/workers/subdomain"), None).await {
            Ok(found) => Ok(found["subdomain"].as_str().filter(|name| !name.is_empty()).map(str::to_owned)),
            Err(error) if error.downcast_ref() == Some(&Refusal::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn set_address(&self, account: &str, name: &str) -> Result<()> {
        self.call(Method::PUT, &format!("/accounts/{account}/workers/subdomain"), Some(json!({ "subdomain": name }))).await.map(drop)
    }

    /// Makes these pages the only ones that `worker` serves.
    pub async fn publish(&self, account: &str, worker: &str, files: &[File<'_>]) -> Result<()> {
        let script = format!("/accounts/{account}/workers/scripts/{worker}");
        let by_hash: HashMap<String, &str> = files.iter().map(|file| (hash(file.html), file.html)).collect();
        let manifest: serde_json::Map<String, Value> =
            files.iter().map(|file| (format!("/{}.html", file.slug), json!({ "hash": hash(file.html), "size": file.html.len() }))).collect();
        let session = self.call(Method::POST, &format!("{script}/assets-upload-session"), Some(json!({ "manifest": manifest }))).await?;
        let upload = session["jwt"].as_str().context("Cloudflare sent an answer Silas can't read.")?;
        let buckets: Vec<Vec<String>> = serde_json::from_value(session["buckets"].clone()).unwrap_or_default();
        let buckets: Vec<_> = buckets.into_iter().filter(|bucket| !bucket.is_empty()).collect();
        let mut done = buckets.is_empty().then(|| upload.to_owned());
        for bucket in buckets {
            let mut form = Form::new();
            for hash in bucket {
                let html = by_hash.get(&hash).context("Cloudflare asked for a file Silas didn't offer.")?;
                let part = Part::text(BASE64_STANDARD.encode(html)).file_name(hash.clone()).mime_str("text/html; charset=utf-8")?;
                form = form.part(hash, part);
            }
            let answer = self.send(Method::POST, &format!("/accounts/{account}/workers/assets/upload?base64=true"), upload, |request| request.multipart(form)).await?;
            done = answer["jwt"].as_str().map(str::to_owned).or(done);
        }
        let done = done.context("Cloudflare didn't confirm the upload.")?;
        let metadata = json!({ "assets": { "jwt": done, "config": { "_headers": HEADERS } }, "compatibility_date": COMPATIBILITY_DATE });
        self.send(Method::PUT, &script, &self.token, |request| request.multipart(Form::new().text("metadata", metadata.to_string()))).await?;
        // Previews off: with them, an earlier version of the pages would keep an address of its own.
        self.call(Method::POST, &format!("{script}/subdomain"), Some(json!({ "enabled": true, "previews_enabled": false }))).await.map(drop)
    }

    /// Takes every page of `worker` offline.
    pub async fn remove(&self, account: &str, worker: &str) -> Result<()> {
        match self.call(Method::DELETE, &format!("/accounts/{account}/workers/scripts/{worker}"), None).await {
            Err(error) if error.downcast_ref() != Some(&Refusal::NotFound) => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Arc, Mutex};

    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method as Verb, Uri};
    use axum::{routing::any, Json, Router};

    use super::*;

    type Asked = Arc<Mutex<Vec<(String, String, String)>>>;

    /// A stand-in for Cloudflare that knows one account and says no to the token "bad".
    pub async fn cloudflare() -> (String, Asked) {
        async fn answer(State(asked): State<Asked>, verb: Verb, uri: Uri, headers: HeaderMap, body: Bytes) -> Json<Value> {
            let token = headers["authorization"].to_str().unwrap().trim_start_matches("Bearer ").to_owned();
            let body = String::from_utf8(body.to_vec()).unwrap();
            asked.lock().unwrap().push((format!("{verb} {}", uri.path()), token.clone(), body.clone()));
            let fail = |code: i64| Json(json!({ "success": false, "errors": [{ "code": code, "message": "No" }], "result": null }));
            let ok = |result: Value| Json(json!({ "success": true, "errors": null, "result": result }));
            if token == "bad" {
                return fail(10000);
            }
            match (verb.as_str(), uri.path().rsplit('/').next().unwrap()) {
                ("GET", "accounts") => ok(json!([{ "id": "acc", "name": "Mine" }])),
                ("GET", "subdomain") => fail(NOT_FOUND),
                ("PUT", "subdomain") if body.contains("taken") => fail(NAME_TAKEN),
                ("POST", "assets-upload-session") => {
                    let manifest: Value = serde_json::from_str(&body).unwrap();
                    let hashes: Vec<Value> = manifest["manifest"].as_object().unwrap().values().map(|file| file["hash"].clone()).collect();
                    ok(json!({ "jwt": "upload", "buckets": [hashes] }))
                }
                ("POST", "upload") => ok(json!({ "jwt": "complete" })),
                ("DELETE", _) => fail(NOT_FOUND),
                _ => ok(json!({})),
            }
        }
        let asked = Asked::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(any(answer)).with_state(asked.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (base, asked)
    }

    fn client(base: &str, token: &str) -> Client {
        Client { http: reqwest::Client::builder().no_proxy().build().unwrap(), ..Client::new(base, token).unwrap() }
    }

    #[tokio::test]
    async fn pages_go_up_in_three_steps_with_previews_off() {
        let (base, asked) = cloudflare().await;
        client(&base, "good").publish("acc", "silas-pages", &[File { slug: "a1", html: "<p>é</p>" }]).await.unwrap();
        let asked = asked.lock().unwrap();
        let steps: Vec<_> = asked.iter().map(|(step, token, _)| (step.trim_start_matches("/accounts/acc"), token.as_str())).collect();
        let script = "/accounts/acc/workers/scripts/silas-pages";
        assert_eq!(steps, [
            (format!("POST {script}/assets-upload-session").as_str(), "good"),
            ("POST /accounts/acc/workers/assets/upload", "upload"),
            (format!("PUT {script}").as_str(), "good"),
            (format!("POST {script}/subdomain").as_str(), "good"),
        ]);
        let manifest: Value = serde_json::from_str(&asked[0].2).unwrap();
        assert_eq!(manifest["manifest"]["/a1.html"], json!({ "hash": hash("<p>é</p>"), "size": 9 }));
        assert!(asked[1].2.contains(&BASE64_STANDARD.encode("<p>é</p>")));
        assert!(asked[2].2.contains(r#""jwt":"complete""#) && asked[2].2.contains("default-src 'none'"));
        assert!(asked[3].2.contains(r#""previews_enabled":false"#));
    }

    #[tokio::test]
    async fn refusals_are_told_apart() {
        let (base, _) = cloudflare().await;
        let good = client(&base, "good");
        assert_eq!(good.accounts().await.unwrap()[0].id, "acc");
        assert_eq!(good.address("acc").await.unwrap(), None);
        assert_eq!(good.set_address("acc", "taken").await.unwrap_err().downcast_ref(), Some(&Refusal::NameTaken));
        good.remove("acc", "gone-already").await.unwrap();
        assert!(is_refused(&client(&base, "bad").accounts().await.unwrap_err()));
    }

    #[test]
    fn a_hash_has_the_length_cloudflare_takes() {
        assert_eq!(hash("x").len(), 32);
        assert_ne!(hash("x"), hash("y"));
    }
}
