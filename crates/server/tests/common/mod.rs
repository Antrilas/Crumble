//! Hilfen für Tests mit echten QUIC-Verbindungen über localhost.
#![allow(dead_code)] // Nicht jeder Test nutzt alles.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use protocol::identity::{self, Identity};
use protocol::look::Look;
use protocol::net::{
    Error, Fingerprint, SERVER_NAME, client_config, read_message, server_config, write_message,
};
use protocol::{Channel, ClientMessage, Login, Peer, PeerId, ServerMessage};
use quinn::{Connection, ConnectionError, Endpoint, RecvStream, SendStream};
use server::Server;
use server::access::Access;
use server::store::Store;
use tokio::time::timeout;

pub const LOCAL: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 0);

/// Leerer Ordner, der am Ende wieder verschwindet.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // Unter Windows bleiben Ordner mit noch offener Datenbank liegen, und Prozessnummern
        // wiederholen sich. Dann den nächsten Namen nehmen.
        loop {
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("claudecord-test-{}-{n}", std::process::id());
            let path = std::env::temp_dir().join(name);
            match std::fs::create_dir(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                result => {
                    result.unwrap();
                    return Self(path);
                }
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub struct TestServer {
    pub address: SocketAddr,
    pub fingerprint: Fingerprint,
    pub access: Access,
    pub server: Arc<Server>,
    pub dir: TempDir,
}

impl TestServer {
    pub fn start() -> Self {
        let dir = TempDir::new();
        let identity = identity::generate().unwrap();
        let fingerprint = Fingerprint::of(&identity.0);
        let endpoint = Endpoint::server(server_config(identity).unwrap(), LOCAL.into()).unwrap();
        let address = endpoint.local_addr().unwrap();
        let store = Store::open(&dir.0).unwrap();
        let server = Server::new(Access::open(&dir.0).unwrap(), store);
        tokio::spawn(server::serve(endpoint, server.clone()));
        Self {
            address,
            fingerprint,
            access: Access::open(&dir.0).unwrap(),
            server,
            dir,
        }
    }

    /// Lässt ein Gerät ohne Konto zu, wie aus der Zeit davor.
    pub fn admit(&self, name: &str, device: &Identity) {
        let device = Fingerprint::of(&device.0).to_string();
        std::fs::write(self.dir.0.join("geraete").join(device), name).unwrap();
    }

    /// Tritt mit einem neuen Gerät bei.
    pub async fn join(&self, name: &str) -> Client {
        self.join_via(self.address, name).await
    }

    pub async fn join_via(&self, address: SocketAddr, name: &str) -> Client {
        let device = identity::generate().unwrap();
        self.admit(name, &device);
        self.hello(address, device, None).await.unwrap()
    }

    pub async fn hello(
        &self,
        address: SocketAddr,
        device: Identity,
        login: Option<Login>,
    ) -> Result<Client, Error> {
        let mut endpoint = Endpoint::client(LOCAL.into())?;
        endpoint.set_default_client_config(client_config(Some(self.fingerprint), device)?);
        let connection = endpoint.connect(address, SERVER_NAME)?.await?;
        let (mut send, mut messages) = connection.open_bi().await?;
        write_message(&mut send, &ClientMessage::Hello { login }).await?;
        match read_message(&mut messages).await? {
            ServerMessage::Welcome {
                id,
                name,
                channels,
                peers,
                looks,
                people,
            } => Ok(Client {
                id,
                name,
                channels,
                peers,
                looks,
                people,
                connection,
                messages,
                send,
            }),
            other => panic!("unerwartet: {other:?}"),
        }
    }
}

pub struct Client {
    pub id: PeerId,
    pub name: String,
    pub channels: Vec<Channel>,
    pub peers: Vec<Peer>,
    pub looks: Vec<(String, Look)>,
    pub people: Vec<String>,
    pub connection: Connection,
    messages: RecvStream,
    send: SendStream,
}

impl Client {
    pub async fn send(&mut self, message: ClientMessage) {
        write_message(&mut self.send, &message).await.unwrap();
    }

    /// Voice-Channel betreten, einschließlich der eigenen Bestätigung.
    pub async fn enter_voice(&mut self, channel: u16) {
        let channel = Some(channel);
        self.send(ClientMessage::Voice { channel }).await;
        let me = self.id;
        loop {
            if matches!(self.next().await, ServerMessage::Peer(p) if p.id == me) {
                return;
            }
        }
    }

    /// Ob der Server die Verbindung beendet, statt zu antworten.
    pub async fn is_refused(&mut self) -> bool {
        let closed = timeout(Duration::from_secs(2), self.connection.closed());
        matches!(closed.await, Ok(ConnectionError::ApplicationClosed(_)))
    }

    pub async fn next(&mut self) -> ServerMessage {
        let message = read_message(&mut self.messages);
        timeout(Duration::from_secs(2), message)
            .await
            .unwrap()
            .unwrap()
    }
}

pub fn copy(identity: &Identity) -> Identity {
    (identity.0.clone(), identity.1.clone_key())
}
