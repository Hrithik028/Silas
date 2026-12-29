use std::{sync::OnceLock, time::Duration};

use anyhow::{ensure, Context, Result};
use reqwest::{redirect::Policy, Client, Response, Url};

fn build(direct: bool, connect: Duration, read: Duration) -> Client {
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(connect)
        .read_timeout(read)
        .user_agent(concat!("Silas/", env!("CARGO_PKG_VERSION")));
    if direct {
        builder = builder.no_proxy();
    }
    builder.build().expect("the HTTP client configuration is static")
}

/// Servers on this computer or the local network (Ollama, LM Studio, test doubles) bypass any system
/// proxy and get ten minutes per read, because a local model can take minutes to load and to read a
/// long prompt before its first token.
pub(crate) fn client(url: &str) -> Client {
    static PROXIED: OnceLock<Client> = OnceLock::new();
    static LOOPBACK: OnceLock<Client> = OnceLock::new();
    static NETWORK: OnceLock<Client> = OnceLock::new();
    let local_read = Duration::from_secs(600);
    if is_loopback(url) {
        LOOPBACK.get_or_init(|| build(true, Duration::from_secs(3), local_read)).clone()
    } else if is_private_network(url) {
        NETWORK.get_or_init(|| build(true, Duration::from_secs(8), local_read)).clone()
    } else {
        PROXIED.get_or_init(|| build(false, Duration::from_secs(15), Duration::from_secs(120))).clone()
    }
}

/// A client for one online service. Security invariant: it speaks HTTPS only, except to a stand-in on this computer,
/// and follows no redirect, so a token never travels to another address.
pub fn service_client(base: &str, connect: Duration, total: Duration) -> Result<Client> {
    Ok(Client::builder()
        .https_only(!is_loopback(base))
        .redirect(Policy::none())
        .referer(false)
        .connect_timeout(connect)
        .timeout(total)
        .user_agent(concat!("Silas/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

/// Whether others on the way could not read what is sent to `url`: it is HTTPS, or never leaves this computer,
/// the local network or a private network such as Tailscale.
pub fn stays_private(url: &Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    url.scheme() == "https"
        || match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(ip)) => {
                let shared = ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]);
                ip.is_loopback() || ip.is_private() || ip.is_link_local() || shared
            }
            Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || matches!(ip.segments()[0] & 0xffc0, 0xfe80) || (ip.segments()[0] & 0xfe00) == 0xfc00,
            Err(_) => !host.contains('.') || [".localhost", ".local", ".lan", ".home.arpa", ".ts.net"].iter().any(|end| host.ends_with(end)),
        }
}

fn is_private_network(url: &str) -> bool {
    Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).is_some_and(|host| {
        match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local(),
            Ok(std::net::IpAddr::V6(ip)) => (ip.segments()[0] & 0xfe00) == 0xfc00,
            Err(_) => host.ends_with(".local") || host.ends_with(".lan"),
        }
    })
}

pub fn is_loopback(url: &str) -> bool {
    Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).is_some_and(|host| {
        host == "localhost"
            || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    })
}

/// Reads a whole answer, giving up once it is longer than `limit` bytes.
pub async fn read_limited(mut response: Response, limit: usize, too_large: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.context("The connection closed while reading the response.")? {
        ensure!(bytes.len() + chunk.len() <= limit, "{too_large}");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod mock {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        task::JoinHandle,
    };

    /// Serves one canned HTTP response on 127.0.0.1 and returns the raw request it received.
    pub(crate) async fn serve(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> (String, JoinHandle<String>) {
        serve_many(vec![(status, content_type.to_owned(), body.into())]).await
    }

    pub(crate) async fn serve_many(responses: Vec<(u16, String, Vec<u8>)>) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut requests = String::new();
            for (status, content_type, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buffer = [0_u8; 4096];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    raw.extend_from_slice(&buffer[..count]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                            .unwrap_or(0);
                        if raw.len() >= end + 4 + length {
                            break;
                        }
                    }
                    if count == 0 {
                        break;
                    }
                }
                requests.push_str(&String::from_utf8_lossy(&raw));
                let head = format!(
                    "HTTP/1.1 {status} Mock\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                for piece in body.chunks(7) {
                    socket.write_all(piece).await.unwrap();
                    socket.flush().await.unwrap();
                }
                socket.shutdown().await.ok();
            }
            requests
        });
        (base, handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_hosts_bypass_the_proxy() {
        assert!(is_loopback("http://127.0.0.1:11434/api/tags"));
        assert!(is_loopback("http://localhost:1234/v1"));
        assert!(is_loopback("http://[::1]:8080/v1"));
        assert!(!is_loopback("https://api.openai.com/v1"));
        assert!(!is_loopback("http://127.0.0.1.example.com/v1"));
        assert!(!is_loopback("not a url"));
        assert!(is_private_network("http://192.168.1.20:1234/v1"));
        assert!(is_private_network("http://studio.local:1234/v1"));
        assert!(!is_private_network("https://api.openai.com/v1"));
        assert!(!is_private_network("http://8.8.8.8/v1"));
    }

    #[test]
    fn plain_http_stays_off_the_internet() {
        let private = |url: &str| stays_private(&Url::parse(url).unwrap());
        for near in ["https://api.example.com", "http://localhost:1", "http://127.0.0.1", "http://[::1]/", "http://192.168.1.2", "http://100.101.1.1", "http://nas:3000/mcp", "http://pc.x.ts.net", "http://[fe80::1]/"] {
            assert!(private(near), "{near}");
        }
        for far in ["http://api.example.com", "http://8.8.8.8", "http://100.128.0.1", "http://192.168.1.2.example.com", "http://[2001:db8::1]/"] {
            assert!(!private(far), "{far}");
        }
    }

    #[tokio::test]
    async fn a_service_client_refuses_plain_http_and_redirects() {
        let limit = Duration::from_secs(5);
        let online = service_client("https://api.example.com", limit, limit).unwrap();
        assert!(online.get("http://127.0.0.1:9/").send().await.unwrap_err().is_builder());
        let (base, server) = mock::serve(302, "text/plain", "").await;
        let answer = service_client(&base, limit, limit).unwrap().get(&base).send().await.unwrap();
        assert_eq!(answer.status(), 302);
        server.await.unwrap();
    }
}
