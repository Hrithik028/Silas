use std::sync::LazyLock;

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::{
    gmail::{Endpoints, GmailAuth, DRIVE_SCOPE},
    google::{self, Api, Session},
    jobs::http_client,
};

const API: Api = Api { product: "Google Drive", library: "drive.googleapis.com" };
const NOT_FOUND: &str = "cannot open this file. Check the link, or share the file with this account.";
/// The most text read from one file.
pub const MAX_TEXT: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct DriveEndpoints {
    pub google: Endpoints,
    pub api: String,
}

impl Default for DriveEndpoints {
    fn default() -> Self {
        Self { google: Endpoints::default(), api: "https://www.googleapis.com/drive/v3/".into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub modified: String,
    pub link: String,
}

fn kind(mime: &str) -> String {
    match mime {
        "application/vnd.google-apps.document" => "Google Doc".into(),
        "application/vnd.google-apps.spreadsheet" => "Google Sheet".into(),
        "application/vnd.google-apps.presentation" => "Google Slides".into(),
        "application/vnd.google-apps.folder" => "Folder".into(),
        other => other.into(),
    }
}

fn file(value: &Value) -> DriveFile {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    DriveFile { id: text("id"), name: text("name"), kind: kind(&text("mimeType")), modified: text("modifiedTime"), link: text("webViewLink") }
}

/// A Drive search: words are matched against names and contents, unless it already uses Drive's
/// query syntax (`name contains 'cv'`, `mimeType = '…'`).
fn query(search: &str) -> String {
    let search = search.trim();
    let syntax = [" contains ", " = ", " != ", " in ", " has ", "modifiedTime", "mimeType"].iter().any(|k| search.contains(k));
    let base = if syntax {
        search.to_owned()
    } else {
        let quoted = search.replace('\\', "\\\\").replace('\'', "\\'");
        format!("(name contains '{quoted}' or fullText contains '{quoted}')")
    };
    format!("{base} and trashed = false")
}

/// The file id in a Drive or Docs link, or a bare id.
pub fn file_id(locator: &str) -> Option<String> {
    static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w-]{10,}$").unwrap());
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^https://(?:docs|drive)\.google\.com/(?:.*/)?(?:d/|open\?id=|file/d/)([\w-]{10,})").unwrap());
    let locator = locator.trim();
    if BARE.is_match(locator) {
        return Some(locator.to_owned());
    }
    LINK.captures(locator).map(|c| c[1].to_owned())
}

async fn open(auth: &GmailAuth, endpoints: &DriveEndpoints) -> Result<Session> {
    google::session(auth, DRIVE_SCOPE, API, &endpoints.google).await
}

/// Files the person can open that match `search`, newest first.
pub async fn search(auth: &GmailAuth, search: &str, max: usize, endpoints: &DriveEndpoints) -> Result<Vec<DriveFile>> {
    let session = open(auth, endpoints).await?;
    let size = max.clamp(1, 50).to_string();
    let q = query(search);
    let request = http_client().get(format!("{}files", endpoints.api)).query(&[
        ("q", q.as_str()),
        ("pageSize", size.as_str()),
        ("orderBy", "modifiedTime desc"),
        ("fields", "files(id,name,mimeType,modifiedTime,webViewLink)"),
        ("includeItemsFromAllDrives", "true"),
        ("supportsAllDrives", "true"),
    ]);
    let found = google::send(request, API, &session, NOT_FOUND).await?;
    Ok(found.get("files").and_then(Value::as_array).map(|files| files.iter().map(file).collect()).unwrap_or_default())
}

/// Proves the Drive API answers for this sign-in.
pub async fn check(auth: &GmailAuth, endpoints: &DriveEndpoints) -> Result<()> {
    let session = open(auth, endpoints).await?;
    let request = http_client().get(format!("{}files", endpoints.api)).query(&[("pageSize", "1"), ("fields", "files(id)")]);
    google::reachable(request, API, &session).await
}

/// A file's text: Docs and Slides as plain text, Sheets as CSV of the first tab, and text files as they are.
pub async fn read(auth: &GmailAuth, locator: &str, endpoints: &DriveEndpoints) -> Result<String> {
    let id = file_id(locator).ok_or_else(|| anyhow!("That is not a Google Drive or Docs link or file id."))?;
    let session = open(auth, endpoints).await?;
    let base = format!("{}files/{id}", endpoints.api);
    let client = http_client();
    let meta = google::send(client.get(&base).query(&[("fields", "id,name,mimeType"), ("supportsAllDrives", "true")]), API, &session, NOT_FOUND).await?;
    let name = meta.get("name").and_then(Value::as_str).unwrap_or("File").to_owned();
    let mime = meta.get("mimeType").and_then(Value::as_str).unwrap_or("").to_owned();
    let export = match mime.as_str() {
        "application/vnd.google-apps.document" | "application/vnd.google-apps.presentation" => Some("text/plain"),
        "application/vnd.google-apps.spreadsheet" => Some("text/csv"),
        _ => None,
    };
    let request = match export {
        Some(format) => client.get(format!("{base}/export")).query(&[("mimeType", format)]),
        None if mime.starts_with("text/") || matches!(mime.as_str(), "application/json" | "application/xml") => {
            client.get(&base).query(&[("alt", "media"), ("supportsAllDrives", "true")])
        }
        None => bail!("Silas cannot read the text of {name} ({}). Download it and attach it to the chat instead.", kind(&mime)),
    };
    let text = google::send_text(request, API, &session, NOT_FOUND).await?;
    Ok(format!("{name} ({})\n\n{}", kind(&mime), google::clip(text, MAX_TEXT)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gmail::OAuthCredential, test_http};
    use serde_json::json;

    pub(crate) fn signed_in(scope: &str) -> GmailAuth {
        GmailAuth::OAuth(OAuthCredential {
            google_id: "id".into(),
            google_secret: "secret".into(),
            google_token: "refresh".into(),
            email: "me@gmail.com".into(),
            scope: scope.into(),
        })
    }

    async fn google() -> DriveEndpoints {
        let base = test_http::serve(|req| {
            let target = req.target.as_str();
            match target {
                "/token" => (200, json!({"access_token": "tok"}).to_string()),
                t if t.starts_with("/drive/files?q=%28name+contains+%27cv%27") => (
                    200,
                    json!({"files": [{"id": "doc1", "name": "CV", "mimeType": "application/vnd.google-apps.document", "modifiedTime": "2026-12-01T00:00:00Z", "webViewLink": "https://docs.google.com/document/d/doc1/edit"}]}).to_string(),
                ),
                t if t.starts_with("/drive/files/doc1234567?") => (200, json!({"name": "CV", "mimeType": "application/vnd.google-apps.document"}).to_string()),
                "/drive/files/doc1234567/export?mimeType=text%2Fplain" => (200, "Data analyst, Sydney".into()),
                t if t.starts_with("/drive/files/photo123456?") => (200, json!({"name": "me.jpg", "mimeType": "image/jpeg"}).to_string()),
                t if t.starts_with("/drive/files/secret1234?") => (404, json!({"error": {"message": "File not found"}}).to_string()),
                t if t.starts_with("/drive/files/off1234567?") => (403, json!({"error": {"message": "Google Drive API has not been used in project 9 before or it is disabled."}}).to_string()),
                _ => (500, String::new()),
            }
        })
        .await;
        DriveEndpoints { google: Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: String::new() }, api: format!("{base}/drive/") }
    }

    #[test]
    fn links_and_plain_words_become_ids_and_queries() {
        assert_eq!(file_id("https://docs.google.com/document/d/1AbC-dEf_ghIJ/edit?usp=sharing").as_deref(), Some("1AbC-dEf_ghIJ"));
        assert_eq!(file_id("https://drive.google.com/file/d/1AbC-dEf_ghIJ/view").as_deref(), Some("1AbC-dEf_ghIJ"));
        assert_eq!(file_id("https://drive.google.com/open?id=1AbC-dEf_ghIJ").as_deref(), Some("1AbC-dEf_ghIJ"));
        assert_eq!(file_id("https://evil.example/d/1AbC-dEf_ghIJ"), None);
        assert_eq!(query("o'brien cv"), r"(name contains 'o\'brien cv' or fullText contains 'o\'brien cv') and trashed = false");
        assert_eq!(query("name contains 'cv'"), "name contains 'cv' and trashed = false");
    }

    #[tokio::test]
    async fn finds_files_and_reads_a_doc_as_text() {
        let endpoints = google().await;
        let auth = signed_in(DRIVE_SCOPE);
        let found = search(&auth, "cv", 5, &endpoints).await.unwrap();
        assert_eq!(found[0].kind, "Google Doc");
        assert_eq!(read(&auth, "https://docs.google.com/document/d/doc1234567/edit", &endpoints).await.unwrap(), "CV (Google Doc)\n\nData analyst, Sydney");
    }

    #[tokio::test]
    async fn says_what_to_do_when_a_file_cannot_be_read() {
        let endpoints = google().await;
        let auth = signed_in(DRIVE_SCOPE);
        let error = |id: &'static str| {
            let (auth, endpoints) = (auth.clone(), endpoints.clone());
            async move { read(&auth, id, &endpoints).await.unwrap_err().to_string() }
        };
        assert!(error("photo123456").await.contains("attach it to the chat"));
        assert!(error("secret1234").await.contains("me@gmail.com cannot open this file"));
        assert!(error("off1234567").await.contains("apis/library/drive.googleapis.com"));
        let sheets_only = signed_in(crate::gmail::SHEETS_SCOPE);
        assert!(read(&sheets_only, "doc1234567", &endpoints).await.unwrap_err().to_string().contains("allow Silas to use Google Drive"));
    }
}
