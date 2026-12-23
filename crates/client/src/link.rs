//! Anmeldung und Verbindungsaufbau.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use protocol::net::{
    DEFAULT_PORT, Error, Fingerprint, SERVER_NAME, client_config, is_version_mismatch,
    is_wrong_server, peer_fingerprint, read_message, write_message,
};
use protocol::{ClientMessage, Login, ServerMessage, closed};
use quinn::{Connection, ConnectionError, Endpoint, RecvStream, SendStream};

use crate::files;

/// Adresse und Schlüssel des Servers, als Text `Host:Port/Schlüssel`. Der Nutzer gibt nur den Host
/// an. Den Schlüssel merkt sich die App beim ersten Kontakt und besteht danach darauf.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    address: String,
    fingerprint: Option<Fingerprint>,
}

impl std::str::FromStr for Server {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        let s = s.trim();
        // Auch eine aus dem Browser kopierte Adresse soll gehen.
        let s = s.strip_prefix("https://").unwrap_or(s);
        let (address, key) = s.split_once('/').unwrap_or((s, ""));
        if address.is_empty() || address.contains(char::is_whitespace) {
            return Err("Please enter the address of your server".into());
        }
        Ok(Self {
            address: match address.contains(':') {
                true => address.to_owned(),
                false => format!("{address}:{DEFAULT_PORT}"),
            },
            fingerprint: match key {
                "" => None,
                key => Some(key.parse()?),
            },
        })
    }
}

impl Server {
    /// `None`, wenn dieses Gerät nicht angemeldet ist.
    pub fn load(data: &Path) -> Result<Option<Self>, Error> {
        Self::read(data, files::SERVER)
    }

    /// Der zuletzt benutzte Server, auch nach dem Abmelden.
    pub fn last(data: &Path) -> Option<Self> {
        Self::read(data, files::LAST_SERVER).ok().flatten()
    }

    /// Wie der Nutzer die Adresse eingibt, also ohne den üblichen Port.
    pub fn host(&self) -> &str {
        let usual = format!(":{DEFAULT_PORT}");
        self.address.strip_suffix(&usual).unwrap_or(&self.address)
    }

    /// Ergänzt den Schlüssel, wenn es derselbe Server wie beim letzten Mal ist.
    fn recall(mut self, data: &Path) -> Self {
        if self.fingerprint.is_none()
            && let Some(last) = Self::last(data)
            && last.address.eq_ignore_ascii_case(&self.address)
        {
            self.fingerprint = last.fingerprint;
        }
        self
    }

    fn read(data: &Path, file: &str) -> Result<Option<Self>, Error> {
        match std::fs::read_to_string(data.join(file)) {
            Ok(text) => Ok(Some(text.parse()?)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Beim nächsten Start ist wieder eine Anmeldung nötig.
    pub fn forget(data: &Path) {
        // Fehlt die Datei, ist das Ziel schon erreicht.
        let _ = std::fs::rename(data.join(files::SERVER), data.join(files::LAST_SERVER));
    }

    fn save(&self, data: &Path, file: &str) -> Result<(), Error> {
        let key = self.fingerprint.map_or(String::new(), |f| f.to_string());
        Ok(std::fs::write(
            data.join(file),
            format!("{}/{key}\n", self.address),
        )?)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FailureKind {
    /// Ein neuer Versuch kann helfen.
    Temporary,
    /// App und Server passen nicht zusammen, bis eine Seite aktualisiert ist.
    Version,
    /// Ein neuer Versuch würde nichts ändern.
    Refused,
    /// Dieses Gerät muss sich mit Name und Passwort anmelden.
    SignedOut,
    /// Das Konto wartet auf Freischaltung.
    Pending,
}

pub struct Failure {
    pub reason: String,
    pub kind: FailureKind,
}

impl Failure {
    pub fn is_final(&self) -> bool {
        !matches!(self.kind, FailureKind::Temporary | FailureKind::Version)
    }
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self {
            reason: e.to_string(),
            kind: FailureKind::Temporary,
        }
    }
}

impl From<ConnectionError> for Failure {
    /// Zeigt den Grund, den der Server nennt, statt der technischen Meldung.
    fn from(reason: ConnectionError) -> Self {
        use FailureKind::*;
        let (reason, kind) = match reason {
            ConnectionError::ApplicationClosed(c) if !c.reason.is_empty() => (
                String::from_utf8_lossy(&c.reason).into_owned(),
                match c.error_code.into_inner() as u32 {
                    0 => Temporary,
                    closed::SIGNED_OUT => SignedOut,
                    closed::PENDING => Pending,
                    _ => Refused,
                },
            ),
            ConnectionError::TimedOut => ("The server is not responding".into(), Temporary),
            e if is_version_mismatch(&e) => (
                "The app and the server have different versions, one of them still needs its update"
                    .into(),
                Version,
            ),
            e if is_wrong_server(&e) => (
                "This server has a different key than before, someone may be impersonating it. \
                 If it was really set up anew, delete crumble_server.txt and \
                 crumble_last_server.txt next to crumble.exe and sign in again."
                    .into(),
                Refused,
            ),
            _ => ("The connection to the server was lost".into(), Temporary),
        };
        Self { reason, kind }
    }
}

pub struct Link {
    pub endpoint: Endpoint,
    pub connection: Connection,
    pub send: SendStream,
    pub receive: RecvStream,
    pub welcome: ServerMessage,
}

impl Link {
    pub async fn open(server: &Server, data: &Path, login: Option<Login>) -> Result<Self, Failure> {
        let (endpoint, connection) = connect(server, data).await?;
        Self::greet(endpoint, connection, login).await
    }

    async fn greet(
        endpoint: Endpoint,
        connection: Connection,
        login: Option<Login>,
    ) -> Result<Self, Failure> {
        let (mut send, mut receive) = connection.open_bi().await?;
        let hello = write_message(&mut send, &ClientMessage::Hello { login }).await;
        let answer = match hello {
            Ok(()) => read_message(&mut receive).await,
            Err(e) => Err(e),
        };
        match answer {
            Ok(welcome @ ServerMessage::Welcome { .. }) => Ok(Self {
                endpoint,
                connection,
                send,
                receive,
                welcome,
            }),
            Ok(_) => Err(Error::from("Unexpected answer from the server").into()),
            // Der Grund steht in der Verbindung, nicht im Fehler des Streams.
            Err(e) => Err(connection.close_reason().map_or(e.into(), Failure::from)),
        }
    }
}

async fn connect(server: &Server, data: &Path) -> Result<(Endpoint, Connection), Failure> {
    let (endpoint, address) = prepare(server, data).await?;
    let connecting = endpoint.connect(address, SERVER_NAME);
    let connection = connecting.map_err(Error::from)?.await?;
    Ok((endpoint, connection))
}

async fn prepare(server: &Server, data: &Path) -> Result<(Endpoint, std::net::SocketAddr), Error> {
    let address = tokio::net::lookup_host(&server.address)
        .await
        .ok()
        .and_then(|mut found| found.next())
        .ok_or("The server cannot be reached")?;
    let local: IpAddr = match address.is_ipv4() {
        true => Ipv4Addr::UNSPECIFIED.into(),
        false => Ipv6Addr::UNSPECIFIED.into(),
    };
    let mut endpoint = Endpoint::client((local, 0).into())?;
    let device = files::device(data)?;
    endpoint.set_default_client_config(client_config(server.fingerprint, device)?);
    Ok((endpoint, address))
}

/// Meldet dieses Gerät mit Name und Passwort an und merkt sich den Server. Wartet das Konto noch
/// auf Freischaltung, ist die Antwort der Hinweis darauf.
pub fn sign_in(server: Server, data: &Path, login: Login) -> Result<SignedIn, Error> {
    let mut server = server.recall(data);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let link = runtime.block_on(async {
        let (endpoint, connection) = connect(&server, data).await?;
        server.fingerprint = peer_fingerprint(&connection);
        server.save(data, files::LAST_SERVER)?;
        let link = Link::greet(endpoint, connection, Some(login)).await?;
        link.connection.close(0u32.into(), b"");
        link.endpoint.wait_idle().await;
        Ok::<_, Failure>(link)
    });
    match link {
        Ok(_) => {
            server.save(data, files::SERVER)?;
            Ok(SignedIn::Yes)
        }
        Err(failure) if failure.kind == FailureKind::Pending => {
            Ok(SignedIn::Pending(failure.reason))
        }
        Err(failure) => Err(failure.reason.into()),
    }
}

pub enum SignedIn {
    Yes,
    Pending(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addresses_need_no_port() {
        for (text, address) in [
            (" chat.example.com ", "chat.example.com:47800"),
            ("https://chat.example.com/", "chat.example.com:47800"),
            ("192.0.2.1", "192.0.2.1:47800"),
            ("localhost:5000", "localhost:5000"),
        ] {
            let server: Server = text.parse().unwrap();
            assert_eq!((&*server.address, server.fingerprint), (address, None));
        }
        let key = "ab".repeat(32);
        let server: Server = format!("localhost:5000/{key}").parse().unwrap();
        assert_eq!(server.fingerprint.unwrap().to_string(), key);
        for text in ["", "/", "a b", "localhost/abc"] {
            assert!(text.parse::<Server>().is_err(), "{text:?}");
        }
    }
}
