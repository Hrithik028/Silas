pub mod devices;
mod dispatch;
mod server;

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Listener, Manager, State};
use tokio::sync::{broadcast, oneshot};

use crate::state::{lock, now_ms, Res};
use devices::{Code, Device, PairError, Saved};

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
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    pub last_seen_at: i64,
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
    pub devices: Vec<DeviceView>,
    pub error: Option<String>,
}

impl Remote {
    pub fn new() -> Self {
        Self::at(silas_core::paths::data_dir().unwrap_or_else(|_| std::env::temp_dir().join("silas")))
    }

    fn at(data_dir: PathBuf) -> Self {
        let saved = Saved::load(&data_dir);
        let (events, _) = broadcast::channel(512);
        Self { data_dir, inner: Mutex::new(Inner { saved, code: None, running: None, error: None }), events }
    }

    fn status(&self) -> RemoteStatus {
        let mut inner = lock(&self.inner);
        if inner.code.as_ref().is_some_and(|c| c.expires_at <= now_ms()) {
            inner.code = None;
        }
        let port = inner.saved.port;
        let urls: Vec<String> = lan_address().map(|ip| format!("http://{ip}:{port}")).into_iter().collect();
        let qr_svg = match (&inner.code, urls.first()) {
            (Some(code), Some(url)) if inner.running.is_some() => qr(&format!("{url}/#pair={}", code.code)),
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
            devices: inner
                .saved
                .devices
                .iter()
                .map(|d| DeviceView { id: d.id.clone(), name: d.name.clone(), paired_at: d.paired_at, last_seen_at: d.last_seen_at })
                .collect(),
            error: inner.error.clone(),
        }
    }

    fn save(&self, inner: &Inner) -> Res<()> {
        inner.saved.save(&self.data_dir).map_err(crate::state::text)
    }

    fn pair(&self, typed: &str, name: &str) -> Result<String, PairError> {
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
        });
        let _ = self.save(&inner);
        Ok(token)
    }

    fn knows(&self, token: &str) -> bool {
        let mut inner = lock(&self.inner);
        let now = now_ms();
        let Some(device) = devices::find_by_token(&mut inner.saved.devices, token) else { return false };
        let stale = now - device.last_seen_at > 10 * 60 * 1000;
        device.last_seen_at = now;
        if stale {
            let _ = self.save(&inner);
        }
        true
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

fn qr(text: &str) -> Option<String> {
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
        let result = server::serve(app.clone(), port, stop_rx).await;
        let remote = app.state::<Remote>();
        let mut inner = lock(&remote.inner);
        if let Err(error) = result {
            inner.error = Some(format!("Silas couldn't open port {port} for phones and tablets: {error}"));
            inner.running = None;
        }
    });
}

/// Forwards the window's events to paired devices and opens the server if the person turned it on.
pub fn setup(app: &AppHandle) {
    let remote = app.state::<Remote>();
    for &name in dispatch::EVENTS {
        let events = remote.events.clone();
        app.listen_any(name, move |event| {
            if events.receiver_count() > 0 {
                let line = format!("{{\"event\":{},\"payload\":{}}}", serde_json::Value::from(name), event.payload());
                let _ = events.send(Arc::from(line));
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

    #[test]
    fn a_paired_device_is_known_until_it_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::at(dir.path().to_path_buf());
        assert_eq!(remote.pair("123456", "iPhone"), Err(PairError::NoCode));
        lock(&remote.inner).code = Some(devices::new_code(now_ms()));
        let code = lock(&remote.inner).code.clone().unwrap().code;
        let token = remote.pair(&code, "  iPhone  ").unwrap();
        assert!(remote.knows(&token));
        assert!(!remote.knows("not-a-token"));
        assert_eq!(remote.pair(&code, "Again"), Err(PairError::NoCode));

        let reopened = Remote::at(dir.path().to_path_buf());
        assert!(reopened.knows(&token));
        let status = reopened.status();
        assert_eq!(status.devices[0].name, "iPhone");
        lock(&reopened.inner).saved.devices.clear();
        assert!(!reopened.knows(&token));
    }

    #[test]
    fn the_pairing_link_is_drawn_as_a_qr_code() {
        let svg = qr("http://192.168.1.20:8740/#pair=123456").unwrap();
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"));
        assert!(svg.contains("<svg"));
    }
}
