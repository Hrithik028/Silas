//! Encryption for paired devices. The phone server answers TLS and plain HTTP on the same port, and `server`
//! decides who may use it unencrypted.
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use base64::prelude::{Engine, BASE64_STANDARD};
use sha2::{Digest, Sha256};
use silas_connectors::secret::SecretStore;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Semaphore};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

const SECRET: &str = "Silas/Phones/Certificate";
/// The first byte of a TLS connection: a handshake record. No HTTP request starts with it.
const TLS_HANDSHAKE: u8 = 0x16;
const GREETING_LIMIT: Duration = Duration::from_secs(15);
const MOST_GREETING: usize = 256;

/// This computer's own certificate. Paired phones trust exactly this one, so it needs no authority to vouch for it.
pub struct Identity {
    certificate: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    pub fn new() -> Result<Self> {
        let made = rcgen::generate_simple_self_signed(vec!["silas.local".to_owned()])?;
        Ok(Self { certificate: made.cert.der().to_vec(), key: made.signing_key.serialize_der() })
    }

    /// The certificate in the keychain, made on first use.
    pub fn load(store: &impl SecretStore) -> Result<Self> {
        if let Some(saved) = store.read(SECRET)?.as_deref().and_then(Self::parse) {
            return Ok(saved);
        }
        let made = Self::new()?;
        store.write(SECRET, &format!("{}.{}", BASE64_STANDARD.encode(&made.certificate), BASE64_STANDARD.encode(&made.key)))?;
        Ok(made)
    }

    fn parse(text: &str) -> Option<Self> {
        let (certificate, key) = text.split_once('.')?;
        let saved = Self { certificate: BASE64_STANDARD.decode(certificate).ok()?, key: BASE64_STANDARD.decode(key).ok()? };
        saved.config().is_ok().then_some(saved)
    }

    /// SHA-256 of the certificate, which the pairing code carries.
    pub fn fingerprint(&self) -> String {
        Sha256::digest(&self.certificate).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn config(&self) -> Result<ServerConfig> {
        // rustls 0.23.48 deprecates the ring provider for lacking post-quantum key exchange; ring is the backend the
        // rest of the app links and cross-compiles for Windows without CMake.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.certificate.clone())], key)
            .context("The saved certificate can't be used")?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    }
}

/// Who is on the other end of a request, and whether others on the network can read it.
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    pub ip: IpAddr,
    pub encrypted: bool,
}

impl Peer {
    /// Encrypted, or never on the network at all: a proxy on this computer such as Tailscale Serve.
    pub fn private(&self) -> bool {
        self.encrypted || self.ip.to_canonical().is_loopback()
    }
}

pub enum Stream {
    Plain(TcpStream),
    Secure(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Secure(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Secure(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Secure(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Secure(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// Hands over connections once they are ready, so a slow or silent device never holds up the others.
pub struct Door {
    ready: mpsc::Receiver<(Stream, Peer)>,
    local: SocketAddr,
    accepting: tokio::task::JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl Door {
    pub fn open(listener: TcpListener, identity: &Identity) -> Result<Self> {
        let local = listener.local_addr()?;
        let acceptor = TlsAcceptor::from(Arc::new(identity.config()?));
        let (sender, ready) = mpsc::channel(16);
        let greeting = Arc::new(Semaphore::new(MOST_GREETING));
        let accepting = tokio::spawn(async move {
            loop {
                let Ok(turn) = greeting.clone().acquire_owned().await else { return };
                let (stream, from) = match listener.accept().await {
                    Ok(accepted) => accepted,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let (acceptor, sender) = (acceptor.clone(), sender.clone());
                tokio::spawn(async move {
                    let _turn = turn;
                    if let Ok(Some(stream)) = tokio::time::timeout(GREETING_LIMIT, greet(stream, &acceptor)).await {
                        let encrypted = matches!(stream, Stream::Secure(_));
                        let _ = sender.send((stream, Peer { ip: from.ip(), encrypted })).await;
                    }
                });
            }
        });
        Ok(Self { ready, local, accepting })
    }
}

async fn greet(stream: TcpStream, acceptor: &TlsAcceptor) -> Option<Stream> {
    let mut first = [0u8; 1];
    if stream.peek(&mut first).await.ok()? == 0 {
        return None;
    }
    if first[0] != TLS_HANDSHAKE {
        return Some(Stream::Plain(stream));
    }
    Some(Stream::Secure(Box::new(acceptor.accept(stream).await.ok()?)))
}

impl Listener for Door {
    type Io = Stream;
    type Addr = Peer;

    async fn accept(&mut self) -> (Stream, Peer) {
        match self.ready.recv().await {
            Some(next) => next,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Peer> {
        Ok(Peer { ip: self.local.ip(), encrypted: false })
    }
}

impl Connected<IncomingStream<'_, Door>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Door>) -> Self {
        *stream.remote_addr()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::extract::ConnectInfo;
    use axum::routing::get;
    use axum::Router;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::rustls::{pki_types::ServerName, ClientConfig, RootCertStore};
    use tokio_rustls::TlsConnector;

    use super::*;

    #[derive(Default)]
    struct Memory(Mutex<Option<String>>);

    impl SecretStore for Memory {
        fn read(&self, _: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, _: &str, secret: &str) -> Result<()> {
            *self.0.lock().unwrap() = Some(secret.to_owned());
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<()> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn the_certificate_is_kept_and_a_damaged_one_is_replaced() {
        let store = Memory::default();
        let first = Identity::load(&store).unwrap().fingerprint();
        assert_eq!(first.len(), 64);
        assert_eq!(Identity::load(&store).unwrap().fingerprint(), first);
        // Windows Credential Manager holds at most 2560 bytes for one credential.
        assert!(store.read("").unwrap().unwrap().len() < 2560);
        store.write("", "AAAA.AAAA").unwrap();
        assert_ne!(Identity::load(&store).unwrap().fingerprint(), first);
    }

    async fn ask(mut stream: impl AsyncRead + AsyncWrite + Unpin) -> String {
        stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut answer = String::new();
        // A peer that closes without a TLS goodbye still answered.
        let _ = stream.read_to_string(&mut answer).await;
        answer
    }

    fn trusting(identity: &Identity) -> TlsConnector {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(identity.certificate.clone())).unwrap();
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let config = ClientConfig::builder_with_provider(Arc::new(provider)).with_safe_default_protocol_versions().unwrap();
        TlsConnector::from(Arc::new(config.with_root_certificates(roots).with_no_client_auth()))
    }

    #[tokio::test]
    async fn one_port_answers_with_and_without_encryption_and_knows_which() {
        let identity = Identity::new().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().route("/", get(|ConnectInfo(peer): ConnectInfo<Peer>| async move { format!("encrypted: {}", peer.encrypted) }));
        let door = Door::open(listener, &identity).unwrap();
        tokio::spawn(async move { axum::serve(door, router.into_make_service_with_connect_info::<Peer>()).await });

        let _silent = TcpStream::connect(address).await.unwrap();
        assert!(ask(TcpStream::connect(address).await.unwrap()).await.ends_with("encrypted: false"));
        let name = || ServerName::try_from("silas.local").unwrap();
        let secure = trusting(&identity).connect(name(), TcpStream::connect(address).await.unwrap()).await.unwrap();
        assert!(ask(secure).await.ends_with("encrypted: true"));
        let stranger = trusting(&Identity::new().unwrap());
        assert!(stranger.connect(name(), TcpStream::connect(address).await.unwrap()).await.is_err());
    }
}
