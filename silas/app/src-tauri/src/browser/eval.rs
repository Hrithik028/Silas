//! Evaluates a script that returns a string in a bot's webview and hands back that string, through
//! each platform's evaluate-with-result call. The callbacks run on the UI thread.

use anyhow::Result;
use tauri::Webview;
use tokio::sync::oneshot;

pub type Answer = oneshot::Receiver<Result<String>>;

#[cfg(target_os = "linux")]
pub fn evaluate(webview: &Webview, script: String) -> Result<Answer> {
    use anyhow::anyhow;
    use javascriptcore::ValueExt;
    use webkit2gtk::WebViewExt;

    let (answer, receiver) = oneshot::channel();
    webview.with_webview(move |platform| {
        platform.inner().evaluate_javascript(&script, None, None, None::<&webkit2gtk::gio::Cancellable>, move |result| {
            let text = match result {
                Ok(value) if value.is_string() => Ok(value.to_str().to_string()),
                Ok(_) => Err(anyhow!("The page script did not return text.")),
                Err(error) => Err(anyhow!("The page could not run the script: {error}")),
            };
            let _ = answer.send(text);
        });
    })?;
    Ok(receiver)
}

#[cfg(windows)]
pub fn evaluate(webview: &Webview, script: String) -> Result<Answer> {
    use anyhow::anyhow;
    use webview2_com::ExecuteScriptCompletedHandler;
    use windows_core::HSTRING;

    let (answer, receiver) = oneshot::channel();
    webview.with_webview(move |platform| {
        // SAFETY: `with_webview` runs this on the UI thread that owns the controller, as WebView2 requires.
        let core = match unsafe { platform.controller().CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                let _ = answer.send(Err(anyhow!("The browser is not ready: {error}")));
                return;
            }
        };
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
            let _ = answer.send(status.map_err(|error| anyhow!("The page could not run the script: {error}")).and_then(|()| decode(&json)));
            Ok(())
        }));
        // SAFETY: as above; a failed call drops the handler, which closes the answer channel.
        let _ = unsafe { core.ExecuteScript(&HSTRING::from(script.as_str()), &handler) };
    })?;
    Ok(receiver)
}

/// WebView2 answers with the script's value as JSON text; `null` when the script threw or could
/// not be parsed.
#[cfg(any(windows, test))]
fn decode(json: &str) -> Result<String> {
    use anyhow::Context;
    serde_json::from_str::<Option<String>>(json)
        .ok()
        .flatten()
        .context("The page could not run the script.")
}

#[cfg(target_os = "macos")]
pub fn evaluate(webview: &Webview, script: String) -> Result<Answer> {
    use anyhow::anyhow;
    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSError, NSString};
    use objc2_web_kit::WKWebView;
    use std::cell::Cell;

    let (answer, receiver) = oneshot::channel();
    webview.with_webview(move |platform| {
        let answer = Cell::new(Some(answer));
        let handler = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            let Some(answer) = answer.take() else { return };
            // SAFETY: WebKit passes null or objects that stay alive for the duration of the callback.
            let (value, error) = unsafe { (value.as_ref(), error.as_ref()) };
            let text = match (value, error) {
                (_, Some(error)) => Err(anyhow!("The page could not run the script: {}", error.localizedDescription())),
                (Some(value), None) => value
                    .downcast_ref::<NSString>()
                    .map(NSString::to_string)
                    .ok_or_else(|| anyhow!("The page script did not return text.")),
                (None, None) => Err(anyhow!("The page script did not return text.")),
            };
            let _ = answer.send(text);
        });
        // SAFETY: on macOS `inner()` is wry's live WKWebView, and `with_webview` runs this on the main
        // thread, which WebKit requires.
        unsafe {
            let view = &*platform.inner().cast::<WKWebView>();
            view.evaluateJavaScript_completionHandler(&NSString::from_str(&script), Some(&handler));
        }
    })?;
    Ok(receiver)
}

#[cfg(target_os = "macos")]
pub async fn is_loading(webview: &Webview) -> Result<bool> {
    use objc2_web_kit::WKWebView;

    let (answer, receiver) = oneshot::channel();
    webview.with_webview(move |platform| {
        // SAFETY: as in `evaluate`: a live WKWebView, used on the main thread.
        let loading = unsafe { (*platform.inner().cast::<WKWebView>()).isLoading() };
        let _ = answer.send(loading);
    })?;
    Ok(receiver.await?)
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn evaluate(_webview: &Webview, _script: String) -> Result<Answer> {
    anyhow::bail!("The built-in browser cannot run page scripts on this system yet. Turn on “Use external Chrome for applications” in Settings.")
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn webview2_json_text_decodes_to_the_string_and_null_is_an_error() {
        assert_eq!(decode(r#""{\"ok\":true,\"value\":2}""#).unwrap(), r#"{"ok":true,"value":2}"#);
        assert!(decode("null").is_err());
        assert!(decode("").is_err());
    }
}
