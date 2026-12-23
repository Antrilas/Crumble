//! Statusseite mit den Messwerten aller Verbindungen.
//!
//! Nur verschlüsselt und nur für freigeschaltete Konten, mit derselben Anmeldung wie in der App.
//! Neue Konten lassen sich hier freischalten, alle Konten löschen. IP-Adressen und Inhalte des
//! Chats zeigt die Seite nicht.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use aws_lc_rs::rand;
use protocol::ChannelId;
use protocol::net::Error;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, rustls};

use crate::access::hex;
use crate::store::MAX_STORAGE;
use crate::{Server, lock, with_store};

const PAGE: &str = include_str!("status.html");
/// Mehr gleichzeitige Anfragen werden abgewiesen, damit niemand das Gespräch stören kann.
const MAX_REQUESTS: usize = 16;
const TIMEOUT: Duration = Duration::from_secs(5);
/// So lange gilt eine Anmeldung im Browser, höchstens bis zum Neustart des Servers.
const SESSION_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Nach dem zufälligen Kennzeichen aus dem Cookie.
pub type Sessions = HashMap<String, Session>;

pub struct Session {
    pub name: String,
    since: Instant,
    /// Gilt nur, solange Konto und Passwort dieselben sind.
    stamp: String,
}

#[derive(Serialize)]
struct Status {
    uptime_s: u64,
    /// Wartende, unter deren Namen es schon Nachrichten oder Chats gibt.
    known: Vec<String>,
    /// Namen der Konten, die auf Freischaltung warten.
    waiting: Vec<String>,
    /// Alle anderen, auch wer gerade nicht da ist.
    users: Vec<String>,
    people: Vec<Person>,
    storage: Storage,
}

/// Alles in Bytes.
#[derive(Serialize)]
struct Storage {
    total: u64,
    free: u64,
    /// Darunter nimmt der Server keine Dateien mehr an.
    min_free: u64,
    /// Dateien aus dem Chat und wie viel sie höchstens belegen dürfen.
    files: u64,
    max_files: u64,
}

#[derive(Serialize)]
struct Person {
    id: u16,
    name: String,
    channel: Option<String>,
    online_s: u64,
    ping_ms: f64,
    /// Vom Server gesendete und davon verlorene Pakete.
    sent: u64,
    lost: u64,
    /// Bytes, die der Server von der Person bekommen und an sie gesendet hat.
    bytes_in: u64,
    bytes_out: u64,
    glitches: u32,
    hears: Vec<Hears>,
}

#[derive(Serialize)]
struct Hears {
    id: u16,
    name: String,
    latency_ms: u16,
    buffer_ms: u16,
    sent: u32,
    lost: u32,
    concealed: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Activate,
    Delete,
}

#[derive(Deserialize)]
struct Decision {
    name: String,
    action: Action,
}

pub async fn serve(listener: TcpListener, tls: rustls::ServerConfig, server: Arc<Server>) {
    let tls = TlsAcceptor::from(Arc::new(tls));
    let slots = Arc::new(Semaphore::new(MAX_REQUESTS));
    loop {
        let Ok((stream, address)) = listener.accept().await else {
            // Etwa zu viele offene Dateien. Kurz warten statt im Kreis zu laufen.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let (server, tls) = (server.clone(), tls.clone());
        tokio::spawn(async move {
            let _ = timeout(TIMEOUT, welcome(stream, tls, address.ip(), &server)).await;
            drop(slot);
        });
    }
}

#[derive(Deserialize)]
struct Login {
    name: String,
    password: String,
}

async fn welcome(
    mut stream: TcpStream,
    tls: TlsAcceptor,
    from: IpAddr,
    server: &Arc<Server>,
) -> Result<(), Error> {
    // Damit beginnt jede TLS-Verbindung. Alles andere kommt unverschlüsselt an.
    const HANDSHAKE: u8 = 0x16;
    let mut first = [0];
    stream.peek(&mut first).await?;
    if first[0] == HANDSHAKE {
        return answer(tls.accept(stream).await?, from, server).await;
    }
    let mut request = [0; 8192];
    let (head, _) = read_request(&mut stream, &mut request).await?;
    let host = header(&head, "host").unwrap_or_default();
    let valid = |c: char| c.is_ascii_alphanumeric() || ".:-[]".contains(c);
    if !host.is_empty() && host.chars().all(valid) {
        let head = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{host}/\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await?;
        stream.shutdown().await?;
    }
    Ok(())
}

/// Liefert den Kopf in Kleinbuchstaben und den Inhalt, soweit der Kopf einen ankündigt.
async fn read_request<'a>(
    stream: &mut (impl AsyncRead + Unpin),
    request: &'a mut [u8],
) -> Result<(String, &'a [u8]), Error> {
    let mut len = 0;
    let (head, body) = loop {
        let end = request[..len].windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(end) = end {
            let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
            let size = header(&head, "content-length").and_then(|v| v.parse().ok());
            let body = end + 4..(end + 4).saturating_add(size.unwrap_or(0));
            if body.end <= len {
                break (head, body);
            }
        }
        match stream.read(&mut request[len..]).await? {
            0 => return Err("Anfrage unvollständig".into()),
            n => len += n,
        }
    };
    Ok((head, &request[body]))
}

/// Beantwortet eine Anfrage, die schon entschlüsselt ist.
pub async fn answer(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    from: IpAddr,
    server: &Arc<Server>,
) -> Result<(), Error> {
    let mut request = [0; 8192];
    let (head, body) = read_request(&mut stream, &mut request).await?;
    let line = head.lines().next().unwrap_or_default();
    // Ein Proxy davor fragt oft mit HTTP/1.0.
    let line = line.rsplit_once(" http/1.").map_or("", |(line, _)| line);
    // Den eigenen Kopf können fremde Webseiten im Browser eines Besuchers nicht mitsenden.
    let own = header(&head, "x-claudecord").is_some();
    let session = header(&head, "cookie")
        .into_iter()
        .flat_map(|cookies| cookies.split(';'))
        .find_map(|cookie| cookie.trim().strip_prefix("session="));
    let signed_in = session.is_some_and(|token| server.is_signed_in(token));
    let mut cookie = String::new();
    let (code, kind, body) = match line {
        "get /" => ("200 OK", "text/html", PAGE.to_owned()),
        "post /anmelden" if own => {
            let login: Login = serde_json::from_slice(body)?;
            let (s, from) = (server.clone(), server.visitor(from, &head));
            match tokio::task::spawn_blocking(move || s.open_session(from, login)).await? {
                Ok(token) => {
                    let seconds = SESSION_LIFETIME.as_secs();
                    cookie = set_cookie(&token, seconds);
                    ("200 OK", "text/plain", String::new())
                }
                Err(e) => ("403 Forbidden", "text/plain", e.to_string()),
            }
        }
        "get /werte" | "post /konten" | "post /abmelden" if !signed_in => (
            "401 Unauthorized",
            "text/plain",
            "Please sign in".to_owned(),
        ),
        "post /abmelden" if own => {
            lock(&server.sessions).remove(session.unwrap_or_default());
            cookie = set_cookie("", 0);
            ("200 OK", "text/plain", String::new())
        }
        "get /werte" => {
            let status = collect(server).await?;
            let body = serde_json::to_string(&status)?;
            ("200 OK", "application/json", body)
        }
        "post /konten" if own => match decide(server, serde_json::from_slice(body)?).await {
            Ok(()) => ("200 OK", "text/plain", String::new()),
            Err(e) => ("409 Conflict", "text/plain", e.to_string()),
        },
        _ => ("404 Not Found", "text/plain", "Not found".to_owned()),
    };
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         X-Robots-Tag: noindex\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; \
         script-src 'unsafe-inline'; connect-src 'self'; img-src data:; frame-ancestors 'none'\r\n\
         {cookie}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

fn set_cookie(token: &str, seconds: u64) -> String {
    format!(
        "Set-Cookie: session={token}; Max-Age={seconds}; Path=/; Secure; HttpOnly; \
         SameSite=Strict\r\n"
    )
}

impl Server {
    fn open_session(&self, from: IpAddr, login: Login) -> Result<String, Error> {
        if !self.may_try(from) {
            return Err("Too many attempts. Wait a few minutes.".into());
        }
        let account = self.access.check_password(&login.name, &login.password);
        self.count(from, &account);
        let account = account.map_err(|refusal| refusal.reason)?;
        let mut token = [0; 32];
        rand::fill(&mut token).map_err(|_| "No randomness available")?;
        let token = hex(&token);
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, s| s.since.elapsed() < SESSION_LIFETIME);
        let session = Session {
            stamp: account.stamp().to_owned(),
            name: account.name,
            since: Instant::now(),
        };
        sessions.insert(token.clone(), session);
        Ok(token)
    }

    /// Wer gelöscht oder gesperrt wurde, ist sofort draußen.
    fn is_signed_in(&self, token: &str) -> bool {
        let sessions = lock(&self.sessions);
        let (name, stamp) = match sessions.get(token) {
            Some(s) if s.since.elapsed() < SESSION_LIFETIME => (s.name.clone(), s.stamp.clone()),
            _ => return false,
        };
        drop(sessions);
        self.access.is_active(&name, &stamp).unwrap_or(false)
    }

    /// Hinter dem Proxy kämen sonst alle von derselben Adresse. Die letzte Angabe stammt von ihm
    /// selbst, davor kann jeder etwas erfinden.
    fn visitor(&self, from: IpAddr, head: &str) -> IpAddr {
        if self.proxy.get() != Some(&from.to_canonical()) {
            return from;
        }
        let named = header(head, "x-forwarded-for").and_then(|v| v.rsplit(',').next());
        named.and_then(|v| v.trim().parse().ok()).unwrap_or(from)
    }
}

/// Wert einer Zeile aus dem Kopf. `head` ist schon kleingeschrieben.
fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| (key == name).then(|| value.trim()))
}

async fn decide(server: &Arc<Server>, Decision { name, action }: Decision) -> Result<(), Error> {
    let server = server.clone();
    tokio::task::spawn_blocking(move || {
        // `{:?}`, weil der Name aus dem Netz kommt.
        let (result, done) = match action {
            Action::Activate => (server.access.admit_waiting(&name), "freigeschaltet"),
            Action::Delete => (server.delete_user(&name), "gelöscht"),
        };
        result?;
        println!("Statusseite: {name:?} {done}");
        server.tell_people()
    })
    .await?
}

async fn collect(server: &Arc<Server>) -> Result<Status, Error> {
    let (channels, waiting, known, users, storage) = with_store(server, |store, server| {
        let access = &server.access;
        let waiting = access.waiting()?;
        let mut known = Vec::new();
        for name in &waiting {
            if store.former_name(name)?.is_some() {
                known.push(name.clone());
            }
        }
        let space = store.space()?;
        let storage = Storage {
            total: space.total,
            free: space.free,
            min_free: server.min_free.load(Ordering::Relaxed),
            files: store.files_size()?,
            max_files: MAX_STORAGE,
        };
        Ok((
            store.channels("")?,
            waiting,
            known,
            access.users()?,
            storage,
        ))
    })
    .await?;
    let channels: HashMap<ChannelId, String> =
        channels.into_iter().map(|c| (c.id, c.name)).collect();
    let members = lock(&server.members);
    let name = |id| members.all.get(&id).map(|m| m.peer.name.clone());
    let mut people: Vec<_> = members
        .all
        .values()
        // Die Seite sehen alle, sie darf Unsichtbare nicht verraten.
        .filter(|m| m.peer.is_visible())
        .map(|m| {
            let stats = m.connection.stats();
            let path = stats.path;
            let hears = m.report.speakers.iter().filter_map(|s| {
                Some(Hears {
                    id: s.id,
                    name: name(s.id)?,
                    latency_ms: s.latency_ms,
                    buffer_ms: s.buffer_ms,
                    sent: s.sent,
                    lost: s.lost,
                    concealed: s.concealed,
                })
            });
            Person {
                id: m.peer.id,
                name: m.peer.name.clone(),
                channel: m.peer.voice.and_then(|id| channels.get(&id).cloned()),
                online_s: m.since.elapsed().as_secs(),
                ping_ms: path.rtt.as_secs_f64() * 1000.0,
                sent: path.sent_packets,
                lost: path.lost_packets,
                bytes_in: stats.udp_rx.bytes,
                bytes_out: stats.udp_tx.bytes,
                glitches: m.report.glitches,
                hears: hears.collect(),
            }
        })
        .collect();
    people.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    Ok(Status {
        uptime_s: server.started.elapsed().as_secs(),
        known,
        waiting,
        users,
        storage,
        people,
    })
}
