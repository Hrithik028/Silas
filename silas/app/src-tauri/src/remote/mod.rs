pub mod devices;
mod dispatch;
mod secure;
mod server;

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use silas_connectors::secret::Keychain;
use tauri::{AppHandle, Listener, Manager, State};
use tokio::sync::{broadcast, oneshot};

use crate::state::{lock, now_ms, Res};
use devices::{Code, Device, PairError, Saved};
use secure::{Identity, Peer};

/// The Android app of the newest release.
const APP_URL: &str = "https://github.com/Hrithik028/Silas/releases/latest/download/Silas-android.apk";

/// Phones and tablets on the same network use Silas through this computer.
pub struct Remote {
    data_dir: PathBuf,
    inner: Mutex<Inner>,
    events: broadcast::Sender<Arc<str>>,
}

struct Inner {
    saved: Saved,
    code: Option<Code>,
    running: Option<oneshot::Sender<()>>,
    error: Option<String>,
    /// The fingerprint of the certificate in use.
    fingerprint: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    pub last_seen_at: i64,
    pub encrypted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub urls: Vec<String>,
    pub code: Option<String>,
    pub code_expires_at: Option<i64>,
    /// An SVG QR code that opens Silas on a phone and pairs it with the current code.
    pub qr_svg: Option<String>,
    pub app_url: &'static str,
    /// An SVG QR code that downloads the Android app.
    pub app_qr_svg: Option<String>,
    pub devices: Vec<DeviceView>,
    /// Whether browsers on the network may connect without encryption.
    pub unencrypted: bool,
    pub error: Option<String>,
}

impl Remote {
    pub fn new() -> Self {
        Self::at(silas_core::paths::data_dir().unwrap_or_else(|_| std::env::temp_dir().join("silas")))
    }

    fn at(data_dir: PathBuf) -> Self {
        let saved = Saved::load(&data_dir);
        let (events, _) = broadcast::channel(512);
        Self { data_dir, inner: Mutex::new(Inner { saved, code: None, running: None, error: None, fingerprint: None }), events }
    }

    fn status(&self) -> RemoteStatus {
        let mut inner = lock(&self.inner);
        if inner.code.as_ref().is_some_and(|c| c.expires_at <= now_ms()) {
            inner.code = None;
        }
        let port = inner.saved.port;
        let urls: Vec<String> = lan_address().map(|ip| format!("http://{ip}:{port}")).into_iter().collect();
        let qr_svg = match (&inner.code, urls.first()) {
            (Some(code), Some(url)) if inner.running.is_some() => qr(&pairing_link(url, &code.code, inner.fingerprint.as_deref())),
            _ => None,
        };
        RemoteStatus {
            enabled: inner.saved.enabled,
            running: inner.running.is_some(),
            port,
            urls,
            code: inner.code.as_ref().map(|c| c.code.clone()),
            code_expires_at: inner.code.as_ref().map(|c| c.expires_at),
            qr_svg,
            app_url: APP_URL,
            app_qr_svg: qr(APP_URL),
            devices: inner
                .saved
                .devices
                .iter()
                .map(|d| DeviceView { id: d.id.clone(), name: d.name.clone(), paired_at: d.paired_at, last_seen_at: d.last_seen_at, encrypted: d.encrypted })
                .collect(),
            unencrypted: inner.saved.allows_unencrypted(),
            error: inner.error.clone(),
        }
    }

    fn save(&self, inner: &Inner) -> Res<()> {
        inner.saved.save(&self.data_dir).map_err(crate::state::text)
    }

    fn pair(&self, typed: &str, name: &str, encrypted: bool) -> Result<String, PairError> {
        let mut inner = lock(&self.inner);
        devices::redeem(&mut inner.code, typed, now_ms())?;
        let token = devices::new_token();
        let now = now_ms();
        let name: String = name.trim().chars().take(60).collect();
        inner.saved.devices.push(Device {
            id: crate::state::new_id(),
            name: if name.is_empty() { "Phone or tablet".into() } else { name },
            token_hash: devices::hash(&token),
            paired_at: now,
            last_seen_at: now,
            encrypted,
        });
        let _ = self.save(&inner);
        Ok(token)
    }

    /// Whether this connection may talk to Silas at all, paired or not.
    fn admits(&self, peer: Peer) -> bool {
        peer.private() || lock(&self.inner).saved.allows_unencrypted()
    }

    fn knows(&self, token: &str, peer: Peer) -> bool {
        let mut inner = lock(&self.inner);
        let now = now_ms();
        let Some(device) = devices::find_by_token(&mut inner.saved.devices, token) else { return false };
        let away = now - device.last_seen_at;
        if away > devices::UNUSED_LIFETIME_MS {
            let id = device.id.clone();
            inner.saved.devices.retain(|d| d.id != id);
            let _ = self.save(&inner);
            return false;
        }
        if device.encrypted && !peer.private() {
            return false;
        }
        let upgraded = peer.encrypted && !device.encrypted;
        device.encrypted |= peer.encrypted;
        device.last_seen_at = now;
        if upgraded || away > 10 * 60 * 1000 {
            let _ = self.save(&inner);
        }
        true
    }

    /// One proof for each paired device, so the device that sent the nonce can find its own, and the same tied to
    /// this computer's certificate.
    fn proofs(&self, nonce: &str) -> Option<(Vec<String>, Vec<String>)> {
        let inner = lock(&self.inner);
        let hashes = || inner.saved.devices.iter().map(|d| d.token_hash.as_str());
        devices::is_nonce(nonce).then(|| {
            let secure = inner.fingerprint.iter().flat_map(|print| hashes().map(move |hash| devices::secure_proof(hash, nonce, print)));
            (hashes().map(|hash| devices::proof(hash, nonce)).collect(), secure.collect())
        })
    }

    fn send(&self, event: &str, payload: &str) {
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(Arc::from(format!("{{\"event\":{},\"payload\":{payload}}}", serde_json::Value::from(event))));
        }
    }

    fn stop(&self) {
        if let Some(stop) = lock(&self.inner).running.take() {
            let _ = stop.send(());
        }
    }
}

/// The address other devices on this network reach this computer at. Connecting a UDP socket
/// sends nothing; it only makes the system pick the outgoing interface.
fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 168, 0, 1), 9)).or_else(|_| socket.connect((Ipv4Addr::new(10, 0, 0, 1), 9))).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The Silas app takes the certificate's fingerprint from here, and a camera app opens the page.
fn pairing_link(url: &str, code: &str, fingerprint: Option<&str>) -> String {
    let key = fingerprint.map(|print| format!("?key={print}")).unwrap_or_default();
    format!("{url}/{key}#pair={code}")
}

pub(crate) fn qr(text: &str) -> Option<String> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some(code.render::<qrcode::render::svg::Color<'_>>().min_dimensions(200, 200).quiet_zone(true).build())
}

fn start(app: &AppHandle) {
    let remote = app.state::<Remote>();
    remote.stop();
    let port = lock(&remote.inner).saved.port;
    let (stop_tx, stop_rx) = oneshot::channel();
    let app = app.clone();
    lock(&remote.inner).error = None;
    lock(&remote.inner).running = Some(stop_tx);
    tauri::async_runtime::spawn(async move {
        let result = run(&app, port, stop_rx).await;
        let remote = app.state::<Remote>();
        let mut inner = lock(&remote.inner);
        if let Err(error) = result {
            inner.error = Some(format!("Silas couldn't open port {port} for phones and tablets: {error:#}"));
            inner.running = None;
        }
    });
}

async fn run(app: &AppHandle, port: u16, stop: oneshot::Receiver<()>) -> anyhow::Result<()> {
    let identity = tokio::task::spawn_blocking(|| Identity::load(&Keychain)).await??;
    lock(&app.state::<Remote>().inner).fingerprint = Some(identity.fingerprint());
    server::serve(app.clone(), port, &identity, stop).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Alert<'a> {
    chat_id: &'a str,
    title: &'a str,
    body: String,
}

/// Tells paired phones with the Silas app about something in a chat, unless the person is looking at Silas here.
pub fn alert(app: &AppHandle, chat_id: &str, title: &str, text: &str) {
    let looking = app.get_window(crate::MAIN_WEBVIEW).is_some_and(|window| window.is_focused().unwrap_or(false));
    if looking {
        return;
    }
    let alert = Alert { chat_id, title, body: crate::routines::run::clip(text, 300) };
    if let Ok(payload) = serde_json::to_string(&alert) {
        app.state::<Remote>().send("phone:alert", &payload);
    }
}

fn bot_name(app: &AppHandle, id: &str) -> Option<String> {
    let state = app.state::<crate::state::Shared>().get().ok()?;
    let name = state.ws().bots.iter().find(|b| b.id == id).map(|b| b.name.clone());
    name
}

/// The chat, title and text of the alert for a bot's finished reply.
fn reply_alert(app: &AppHandle, payload: &str) -> Option<(String, String, String)> {
    let done: serde_json::Value = serde_json::from_str(payload).ok()?;
    let text = |at: &str| done.pointer(at).and_then(serde_json::Value::as_str);
    if done.get("more")?.as_bool()? {
        return None;
    }
    let bot = bot_name(app, text("/botId")?)?;
    Some((text("/chatId")?.to_owned(), format!("{bot} replied"), text("/message/text")?.to_owned()))
}

/// The chat, title and text of the alert for a step that waits for the person.
fn approval_alert(app: &AppHandle, payload: &str) -> Option<(String, String, String)> {
    let request: serde_json::Value = serde_json::from_str(payload).ok()?;
    let field = |name: &str| request.get(name).and_then(serde_json::Value::as_str);
    let bot = field("botId").and_then(|id| bot_name(app, id)).unwrap_or_else(|| "A bot".to_owned());
    let site = request.pointer("/signIn/site").and_then(serde_json::Value::as_str);
    let body = match site {
        Some(site) => format!("Sign in to {site} on your computer."),
        None => format!("Wants to use {}.", field("tool")?.replace("__", " ").replace('_', " ")),
    };
    Some((field("chatId")?.to_owned(), format!("{bot} needs your OK"), body))
}

/// Forwards the window's events to paired devices and opens the server if the person turned it on.
pub fn setup(app: &AppHandle) {
    let remote = app.state::<Remote>();
    for &name in dispatch::EVENTS {
        let handle = app.clone();
        app.listen_any(name, move |event| handle.state::<Remote>().send(name, event.payload()));
    }
    for (name, read) in [("approval:request", approval_alert as fn(&AppHandle, &str) -> Option<(String, String, String)>), ("reply:done", reply_alert)] {
        let handle = app.clone();
        app.listen_any(name, move |event| {
            if let Some((chat_id, title, body)) = read(&handle, event.payload()) {
                alert(&handle, &chat_id, &title, &body);
            }
        });
    }
    if lock(&remote.inner).saved.enabled {
        start(app);
    }
}

#[tauri::command]
pub async fn remote_status(remote: State<'_, Remote>) -> Res<RemoteStatus> {
    Ok(remote.status())
}

#[tauri::command]
pub async fn remote_set_enabled(app: AppHandle, remote: State<'_, Remote>, enabled: bool) -> Res<RemoteStatus> {
    {
        let mut inner = lock(&remote.inner);
        inner.saved.enabled = enabled;
        remote.save(&inner)?;
        if !enabled {
            inner.code = None;
            inner.error = None;
        }
    }
    if enabled {
        start(&app);
        let mut inner = lock(&remote.inner);
        if inner.saved.devices.is_empty() {
            inner.code = Some(devices::new_code(now_ms()));
        }
    } else {
        remote.stop();
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    Ok(remote.status())
}

#[tauri::command]
pub async fn remote_allow_unencrypted(remote: State<'_, Remote>, allow: bool) -> Res<RemoteStatus> {
    {
        let mut inner = lock(&remote.inner);
        inner.saved.unencrypted = Some(allow);
        remote.save(&inner)?;
    }
    Ok(remote.status())
}

#[tauri::command]
pub async fn remote_new_code(remote: State<'_, Remote>) -> Res<RemoteStatus> {
    lock(&remote.inner).code = Some(devices::new_code(now_ms()));
    Ok(remote.status())
}

#[tauri::command]
pub async fn remote_forget(remote: State<'_, Remote>, device_id: String) -> Res<RemoteStatus> {
    {
        let mut inner = lock(&remote.inner);
        inner.saved.devices.retain(|d| d.id != device_id);
        remote.save(&inner)?;
    }
    Ok(remote.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIFI: Peer = Peer { ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 30)), encrypted: false };
    const SECURE: Peer = Peer { encrypted: true, ..WIFI };
    const PROXY: Peer = Peer { ip: IpAddr::V4(Ipv4Addr::LOCALHOST), encrypted: false };

    fn paired(remote: &Remote, encrypted: bool) -> String {
        lock(&remote.inner).code = Some(devices::new_code(now_ms()));
        let code = lock(&remote.inner).code.clone().unwrap().code;
        remote.pair(&code, "  iPhone  ", encrypted).unwrap()
    }

    #[test]
    fn a_paired_device_is_known_until_it_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::at(dir.path().to_path_buf());
        assert_eq!(remote.pair("123456", "iPhone", true), Err(PairError::NoCode));
        let token = paired(&remote, true);
        assert!(remote.knows(&token, SECURE));
        assert!(!remote.knows("not-a-token", SECURE));
        assert_eq!(remote.pair("123456", "Again", true), Err(PairError::NoCode));

        let reopened = Remote::at(dir.path().to_path_buf());
        assert!(reopened.knows(&token, SECURE));
        let status = reopened.status();
        assert_eq!(status.devices[0].name, "iPhone");
        lock(&reopened.inner).saved.devices.clear();
        assert!(!reopened.knows(&token, SECURE));
    }

    #[test]
    fn a_device_that_connected_encrypted_never_goes_back() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::at(dir.path().to_path_buf());
        assert!(!remote.admits(WIFI));
        assert!(remote.admits(SECURE) && remote.admits(PROXY));

        let token = paired(&remote, false);
        assert!(remote.admits(WIFI));
        assert!(remote.knows(&token, WIFI));
        assert!(remote.knows(&token, SECURE));
        assert!(!remote.knows(&token, WIFI));
        assert!(remote.knows(&token, PROXY));
        assert!(!remote.admits(WIFI));
        assert!(!Remote::at(dir.path().to_path_buf()).knows(&token, WIFI));
    }

    #[test]
    fn a_device_left_unused_for_months_pairs_again() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::at(dir.path().to_path_buf());
        let token = paired(&remote, true);
        lock(&remote.inner).saved.devices[0].last_seen_at = now_ms() - devices::UNUSED_LIFETIME_MS - 1;
        assert!(!remote.knows(&token, SECURE));
        assert!(remote.status().devices.is_empty());
    }

    #[test]
    fn the_pairing_link_is_drawn_as_a_qr_code() {
        let link = pairing_link("http://192.168.1.20:8740", "123456", Some("ab12"));
        assert_eq!(link, "http://192.168.1.20:8740/?key=ab12#pair=123456");
        let svg = qr(&link).unwrap();
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"));
        assert!(svg.contains("<svg"));
    }

    #[test]
    fn a_paired_device_finds_its_computer_by_its_proof() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::at(dir.path().to_path_buf());
        let hash = devices::hash(&paired(&remote, true));
        let nonce = "0123456789abcdef0123456789abcdef";
        assert_eq!(remote.proofs(nonce).unwrap(), (vec![devices::proof(&hash, nonce)], vec![]));
        lock(&remote.inner).fingerprint = Some("print".into());
        assert_eq!(remote.proofs(nonce).unwrap().1, [devices::secure_proof(&hash, nonce, "print")]);
        assert!(remote.proofs("short").is_none());
    }
}
