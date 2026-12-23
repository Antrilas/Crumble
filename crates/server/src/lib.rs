//! Leitet Sprachpakete an die anderen im selben Voice-Channel weiter und speichert den
//! Textchat. Dekodiert und mischt nichts.

pub mod access;
mod disk;
mod files;
mod picture;
pub mod status;
pub mod store;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use access::{Access, Refusal};
use bytes::{Bytes, BytesMut};
use protocol::net::{Error, Fingerprint, peer_fingerprint, read_message, write_message};
use protocol::{
    ChannelId, ChannelKind, ClientMessage, Login, MAX_FILES, PasswordChange, Peer, PeerId, Report,
    ServerMessage, Silence, Status, clean_post, closed, voice,
};
use quinn::{Connection, Endpoint, Incoming, RecvStream};
use store::{Audience, Store};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::time::timeout;

/// Reichlich für den Freundeskreis, begrenzt den Schaden durch Fremde.
const MAX_CONNECTIONS: usize = 32;
/// So viel Platz bleibt auf dem Laufwerk immer frei.
const MIN_FREE: u64 = 100_000_000;
/// Davon so viele je Adresse, die sich noch nicht angemeldet haben.
const MAX_GREETING: u32 = 6;
/// So lange darf es bis zur vollständigen Anmeldung dauern.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// So oft darf eine Adresse in dieser Zeit ein Passwort versuchen oder ein Konto anlegen.
const MAX_ATTEMPTS: u32 = 50;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(10 * 60);

struct Member {
    device: Fingerprint,
    peer: Peer,
    connection: Connection,
    messages: UnboundedSender<ServerMessage>,
    since: Instant,
    report: Report,
}

#[derive(Default)]
struct Members {
    all: HashMap<PeerId, Member>,
    last_id: PeerId,
}

/// Wer beides braucht, sperrt erst `store`, dann `members`. Änderungen am Verlauf werden noch
/// unter der Sperre von `store` gemeldet, damit alle sie in derselben Reihenfolge sehen.
pub struct Server {
    access: Access,
    store: Mutex<Store>,
    members: Mutex<Members>,
    /// Versuche mit Passwort je Adresse, seit dem Beginn des Zeitfensters.
    attempts: Mutex<HashMap<IpAddr, (Instant, u32)>>,
    /// Uploads dürfen den freien Platz nicht unter diesen Wert drücken, in Bytes.
    pub min_free: AtomicU64,
    /// Platz für laufende Uploads.
    reserved: AtomicU64,
    /// Noch nicht angemeldete Verbindungen je Adresse.
    greeting: Mutex<HashMap<IpAddr, u32>>,
    proxy: OnceLock<IpAddr>,
    /// Im Browser angemeldete Personen.
    sessions: Mutex<status::Sessions>,
    started: Instant,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("Zustand beschädigt")
}

impl Members {
    // Fehlschläge beim Senden sind überall egal: Dann endet die Verbindung ohnehin gerade.
    fn tell(&self, id: PeerId, message: ServerMessage) {
        if let Some(member) = self.all.get(&id) {
            let _ = member.messages.send(message);
        }
    }

    fn tell_all(&self, message: ServerMessage) {
        for member in self.all.values() {
            let _ = member.messages.send(message.clone());
        }
    }

    fn tell_audience(&self, audience: &Audience, message: ServerMessage) {
        for member in self.all.values() {
            if audience.includes(&member.peer.name) {
                let _ = member.messages.send(message.clone());
            }
        }
    }

    /// Sagt allen, die es wissen dürfen, wie es um jemanden steht. Wer gerade unsichtbar wurde,
    /// ist für die anderen weg.
    fn tell_peer(&self, peer: &Peer, was_visible: bool) {
        for member in self.all.values() {
            let message = if peer.is_visible_to(&member.peer.name) {
                ServerMessage::Peer(peer.clone())
            } else if was_visible {
                ServerMessage::Left { id: peer.id }
            } else {
                continue;
            };
            let _ = member.messages.send(message);
        }
    }

    /// Nimmt jemanden auf und sagt es den anderen.
    fn join(
        &mut self,
        device: Fingerprint,
        name: String,
        status: Status,
        connection: Connection,
        messages: UnboundedSender<ServerMessage>,
    ) -> PeerId {
        // Nach einem Netzabbruch meldet sich ein Gerät oft neu an, bevor die alte Verbindung
        // abgelaufen ist. Die neue ersetzt die alte.
        let old = self.all.iter().find(|(_, m)| m.device == device);
        if let Some(old) = old.map(|(id, _)| *id) {
            self.all[&old]
                .connection
                .close(closed::REFUSED.into(), "Signed in elsewhere".as_bytes());
            self.leave(old);
        }
        // Fortlaufend, damit verspätete Pakete nicht bei einem Nachfolger landen.
        loop {
            self.last_id = self.last_id.wrapping_add(1);
            if !self.all.contains_key(&self.last_id) {
                break;
            }
        }
        let id = self.last_id;
        let peer = Peer {
            id,
            name,
            voice: None,
            status,
            silence: Silence::default(),
        };
        self.tell_peer(&peer, false);
        let member = Member {
            device,
            peer,
            connection,
            messages,
            since: Instant::now(),
            report: Report::default(),
        };
        self.all.insert(id, member);
        id
    }

    fn leave(&mut self, id: PeerId) {
        let Some(Member { peer, .. }) = self.all.remove(&id) else {
            return;
        };
        for member in self.all.values() {
            if peer.is_visible_to(&member.peer.name) {
                let _ = member.messages.send(ServerMessage::Left { id });
            }
        }
    }

    fn enter_voice(&mut self, id: PeerId, channel: Option<ChannelId>) {
        if let Some(member) = self.all.get_mut(&id) {
            let was_visible = member.peer.is_visible();
            member.peer.voice = channel;
            member.report = Report::default();
            let peer = member.peer.clone();
            self.tell_peer(&peer, was_visible);
        }
    }

    /// Außerhalb eines Voice-Channels geht es niemanden an, beim Betreten erfahren es alle.
    fn set_silence(&mut self, id: PeerId, silence: Silence) {
        let Some(member) = self.all.get_mut(&id) else {
            return;
        };
        let changed = member.peer.silence != silence;
        member.peer.silence = silence;
        if changed && member.peer.voice.is_some() {
            let peer = member.peer.clone();
            self.tell_peer(&peer, true);
        }
    }

    /// Gilt für alle Geräte der Person.
    fn set_status(&mut self, name: &str, status: Status) {
        let mut changed = Vec::new();
        for member in self.all.values_mut().filter(|m| m.peer.name == name) {
            let was_visible = member.peer.is_visible();
            member.peer.status = status;
            changed.push((member.peer.clone(), was_visible));
        }
        for (peer, was_visible) in changed {
            self.tell_peer(&peer, was_visible);
        }
    }

    /// Leitet Sprache an die anderen im selben Voice-Channel weiter.
    fn forward(&self, id: PeerId, datagram: Bytes) {
        let Some(channel) = self.all.get(&id).and_then(|m| m.peer.voice) else {
            return;
        };
        for (other, member) in &self.all {
            if *other != id && member.peer.voice == Some(channel) {
                // Unzuverlässig ist gewollt, ein verlorenes Paket überbrückt der Empfänger.
                let _ = member.connection.send_datagram(datagram.clone());
            }
        }
    }
}

impl Server {
    pub fn new(access: Access, store: Store) -> Arc<Self> {
        if let Err(e) = store.remove_leftovers() {
            println!("Aufräumen der Dateien: {e}");
        }
        Arc::new(Self {
            access,
            store: Mutex::new(store),
            members: Mutex::default(),
            attempts: Mutex::default(),
            min_free: AtomicU64::new(MIN_FREE),
            reserved: AtomicU64::new(0),
            greeting: Mutex::default(),
            proxy: OnceLock::new(),
            sessions: Mutex::default(),
            started: Instant::now(),
        })
    }

    /// Glaubt diesem Reverse-Proxy, von welcher Adresse eine Anfrage kommt.
    pub fn trust_proxy(&self, address: IpAddr) {
        let _ = self.proxy.set(address.to_canonical());
    }

    /// Läuft in einem eigenen Thread, Passwörter zu prüfen dauert.
    fn admit(
        &self,
        address: IpAddr,
        device: Fingerprint,
        login: Option<Login>,
    ) -> Result<String, Refusal> {
        let Some(login) = login else {
            return self.access.login(device);
        };
        let Login { name, password, .. } = &login;
        if login.register {
            // Ein Tippfehler im Namen ist kein Rateversuch.
            Access::check_new(name, password)?;
        }
        if !self.may_try(address) {
            return Err("Too many attempts. Wait a few minutes.".into());
        }
        let former = match login.register {
            true => lock(&self.store).former_name(name)?,
            false => None,
        };
        let name = former.as_ref().unwrap_or(name);
        if login.register && !self.access.register(device, name, password)? {
            println!("Neues Konto wartet auf Freischaltung: {}", name.trim());
            self.succeeded(address);
            return Err(Refusal {
                code: closed::PENDING,
                reason: "Your account has been created and now needs to be activated".into(),
            });
        }
        let result = self.access.sign_in(device, name, password);
        self.count(address, &result);
        result
    }

    /// Wie [`Self::admit`] nur in einem eigenen Thread. Alle anderen Geräte und Browser der
    /// Person sind danach abgemeldet, sonst hülfe ein neues Passwort nicht gegen Fremde.
    fn change_password(
        &self,
        id: PeerId,
        address: IpAddr,
        name: &str,
        change: &PasswordChange,
    ) -> Result<(), Error> {
        if !self.may_try(address) {
            return Err("Too many attempts. Wait a few minutes.".into());
        }
        let device = lock(&self.members).all.get(&id).map(|m| m.device);
        let device = device.ok_or("Already gone")?;
        self.access
            .change_password(device, name, &change.old, &change.new)?;
        self.succeeded(address);
        lock(&self.sessions).retain(|_, s| !access::same(&s.name, name));
        for (other, member) in &lock(&self.members).all {
            if *other != id && access::same(&member.peer.name, name) {
                let reason = "Your password has been changed. Please sign in again";
                let code = closed::SIGNED_OUT.into();
                member.connection.close(code, reason.as_bytes());
            }
        }
        Ok(())
    }

    /// Löscht Konto und Geräte einer Person und trennt sie. Ihre Nachrichten bleiben.
    fn delete_user(&self, name: &str) -> Result<(), Error> {
        if self.access.remove(name)? == 0 {
            return Err(format!("No user named \"{name}\"").into());
        }
        let members = lock(&self.members);
        for member in members.all.values() {
            if access::same(&member.peer.name, name) {
                let reason = "Your account has been deleted";
                let code = closed::SIGNED_OUT.into();
                member.connection.close(code, reason.as_bytes());
            }
        }
        Ok(())
    }

    /// Sagt allen, wer den Server nutzen darf.
    fn tell_people(&self) -> Result<(), Error> {
        let people = self.access.users()?;
        lock(&self.members).tell_all(ServerMessage::People(people));
        Ok(())
    }

    fn may_try(&self, address: IpAddr) -> bool {
        let mut attempts = lock(&self.attempts);
        attempts.retain(|_, (since, _)| since.elapsed() < ATTEMPT_WINDOW);
        let (_, count) = attempts
            .entry(network(address))
            .or_insert((Instant::now(), 0));
        *count += 1;
        *count <= MAX_ATTEMPTS
    }

    /// Wer nur noch auf die Freischaltung wartet, hatte das richtige Passwort.
    fn count<T>(&self, address: IpAddr, result: &Result<T, Refusal>) {
        if !matches!(result, Err(refusal) if refusal.code != closed::PENDING) {
            self.succeeded(address);
        }
    }

    /// Gezählt werden sollen nur Fehlversuche.
    fn succeeded(&self, address: IpAddr) {
        if let Some((_, count)) = lock(&self.attempts).get_mut(&network(address)) {
            *count = count.saturating_sub(1);
        }
    }
}

/// Bei IPv6 hat jeder Anschluss unzählige Adressen, dort zählt das Netz.
fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((v6.to_bits() >> 64 << 64).into()),
        v4 => v4,
    }
}

/// Zählt eine Verbindung mit, bis sie angemeldet ist.
struct Greeting(Arc<Server>, IpAddr);

impl Greeting {
    /// `None`, wenn von dort schon zu viele warten.
    fn new(server: &Arc<Server>, address: IpAddr) -> Option<Self> {
        let address = network(address);
        let mut greeting = lock(&server.greeting);
        let count = greeting.entry(address).or_default();
        (*count < MAX_GREETING).then(|| {
            *count += 1;
            Self(server.clone(), address)
        })
    }
}

impl Drop for Greeting {
    fn drop(&mut self) {
        let mut greeting = lock(&self.0.greeting);
        if let Some(count) = greeting.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                greeting.remove(&self.1);
            }
        }
    }
}

/// Nimmt Verbindungen an, bis der Endpoint geschlossen wird.
pub async fn serve(endpoint: Endpoint, server: Arc<Server>) {
    while let Some(incoming) = endpoint.accept().await {
        // Erst die Absenderadresse bestätigen lassen. Sonst könnten gefälschte Pakete alle
        // Plätze belegen.
        if !incoming.remote_address_validated() {
            let _ = incoming.retry();
            continue;
        }
        if endpoint.open_connections() >= MAX_CONNECTIONS {
            incoming.refuse();
            continue;
        }
        let Some(greeting) = Greeting::new(&server, incoming.remote_address().ip()) else {
            incoming.refuse();
            continue;
        };
        let server = server.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(incoming, server, greeting).await {
                // Ohne Adresse: IP-Adressen gehören in kein Protokoll.
                println!("Verbindung gescheitert: {e}");
            }
        });
    }
}

async fn handle(incoming: Incoming, server: Arc<Server>, greeting: Greeting) -> Result<(), Error> {
    let hello = async {
        let connection = incoming.await?;
        let (send, mut receive) = connection.accept_bi().await?;
        let ClientMessage::Hello { login } = read_message(&mut receive).await? else {
            return Err("keine Anmeldung".into());
        };
        Ok::<_, Error>((connection, send, receive, login))
    };
    let (connection, mut send, receive, login) = timeout(HELLO_TIMEOUT, hello)
        .await
        .map_err(|_| "keine Anmeldung")??;

    let device = peer_fingerprint(&connection).ok_or("kein Zertifikat")?;
    let (s, address) = (server.clone(), connection.remote_address().ip());
    let admit = tokio::task::spawn_blocking(move || s.admit(address, device, login));
    let admitted = admit.await?;
    drop(greeting);
    let name = match admitted {
        Ok(name) => name,
        Err(Refusal { code, reason }) => {
            connection.close(code.into(), reason.as_bytes());
            return Err(format!("abgewiesen: {reason}").into());
        }
    };

    let (messages, mut outbox) = unbounded_channel();
    let (person, c) = (name.clone(), connection.clone());
    let id = with_store(&server, move |store, server| {
        let (channels, looks) = (store.channels(&person)?, store.looks()?);
        let (people, status) = (server.access.users()?, store.status(&person)?);
        let mut members = lock(&server.members);
        let id = members.join(device, person.clone(), status, c, messages);
        let peers = members.all.values().map(|m| &m.peer);
        let peers = peers
            .filter(|p| p.is_visible_to(&person))
            .cloned()
            .collect();
        let welcome = ServerMessage::Welcome {
            id,
            name: person,
            channels,
            peers,
            looks,
            people,
        };
        members.tell(id, welcome);
        Ok(id)
    })
    .await?;
    println!("{name} ({id}) ist da");

    let write = async {
        while let Some(message) = outbox.recv().await {
            write_message(&mut send, &message).await?;
        }
        Ok(())
    };
    let voice = async {
        loop {
            let datagram = connection.read_datagram().await?;
            if voice::Voice::parse(&datagram).is_some() {
                let mut datagram = BytesMut::from(datagram);
                voice::set_speaker(&mut datagram, id);
                lock(&server.members).forward(id, datagram.freeze());
            }
        }
    };
    let result: Result<(), Error> = tokio::select! {
        r = write => r,
        r = voice => r,
        r = files::serve(&server, &connection, id, &name) => r,
        r = requests(&server, receive, id, connection.remote_address().ip(), &name) => r,
    };
    lock(&server.members).leave(id);
    let reason = match (connection.close_reason(), result) {
        (Some(reason), _) => reason.to_string(),
        (None, Err(e)) => {
            connection.close(closed::REFUSED.into(), e.to_string().as_bytes());
            e.to_string()
        }
        (None, Ok(())) => String::new(),
    };
    println!("{name} ({id}) ist weg: {reason}");
    Ok(())
}

/// Führt Arbeit an der Datenbank in einem eigenen Thread aus. Auf die Festplatte zu warten
/// darf die Weiterleitung der Sprache nicht aufhalten.
async fn with_store<T: Send + 'static>(
    server: &Arc<Server>,
    work: impl FnOnce(&mut Store, &Server) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let server = server.clone();
    tokio::task::spawn_blocking(move || work(&mut lock(&server.store), &server)).await?
}

/// Ob es am Server liegt, etwa an einer vollen Festplatte, und nicht an der Anfrage.
fn is_internal(e: &Error) -> bool {
    e.is::<rusqlite::Error>() || e.is::<std::io::Error>()
}

/// Bearbeitet die Anfragen eines Clients. Eine ungültige beendet seine Verbindung.
async fn requests(
    server: &Arc<Server>,
    mut receive: RecvStream,
    id: PeerId,
    address: IpAddr,
    name: &str,
) -> Result<(), Error> {
    loop {
        let request: ClientMessage = read_message(&mut receive).await?;
        let name = name.to_owned();
        if let ClientMessage::ChangePassword(change) = request {
            // Dauert lange und braucht die Datenbank nicht, soll die anderen also nicht aufhalten.
            let s = server.clone();
            let work = move || s.change_password(id, address, &name, &change);
            let result = tokio::task::spawn_blocking(work).await?;
            let error = result.err().map(|e| e.to_string());
            lock(&server.members).tell(id, ServerMessage::PasswordChanged(error));
            continue;
        }
        let work =
            move |store: &mut Store, server: &Server| answer(store, server, id, &name, request);
        match with_store(server, work).await {
            // Das Gespräch soll daran nicht enden. Eine Nachricht zeigt die App weiter als
            // unbestätigt und schickt sie beim nächsten Verbinden noch einmal.
            Err(e) if is_internal(&e) => println!("Speichern gescheitert: {e}"),
            result => result?,
        }
    }
}

fn answer(
    store: &mut Store,
    server: &Server,
    id: PeerId,
    name: &str,
    request: ClientMessage,
) -> Result<(), Error> {
    // Fremde Direktchats sehen genauso aus wie Channels, die es nicht gibt.
    let check = |store: &Store, channel, voice| match store.audience(channel)? {
        Some((kind, audience))
            if (kind == ChannelKind::Voice) == voice && audience.includes(name) =>
        {
            Ok::<_, Error>(audience)
        }
        _ => Err("This channel does not exist".into()),
    };
    let check_text =
        |text, has_files| clean_post(text, has_files).ok_or("The message is empty or too long");
    match request {
        ClientMessage::Hello { .. } => return Err("Already signed in".into()),
        ClientMessage::ChangePassword(_) => unreachable!("siehe requests"),
        ClientMessage::Look(look) => {
            if !look.is_valid() || !look.may_belong_to(name) {
                return Err("This cookie does not exist".into());
            }
            store.set_look(name, &look)?;
            let name = name.to_owned();
            lock(&server.members).tell_all(ServerMessage::Look { name, look });
        }
        ClientMessage::Silence(silence) => lock(&server.members).set_silence(id, silence),
        ClientMessage::Status(status) => {
            store.set_status(name, status)?;
            lock(&server.members).set_status(name, status);
        }
        ClientMessage::Voice { channel } => {
            if let Some(channel) = channel {
                check(store, channel, true)?;
            }
            lock(&server.members).enter_voice(id, channel);
        }
        ClientMessage::History { channel, before } => {
            check(store, channel, false)?;
            let (messages, more) = store.history(channel, before)?;
            let history = ServerMessage::History {
                channel,
                before,
                messages,
                more,
            };
            lock(&server.members).tell(id, history);
        }
        ClientMessage::Post {
            channel,
            key,
            text,
            files,
        } => {
            let audience = check(store, channel, false)?;
            if files.len() > MAX_FILES {
                return Err("Too many files".into());
            }
            let text = check_text(&text, !files.is_empty())?;
            match store.post(channel, name, key, text, &files)? {
                Some(message) => {
                    let posted = ServerMessage::Posted { key, message };
                    lock(&server.members).tell_audience(&audience, posted);
                }
                // Kam schon vor dem Netzabbruch an, nur die Bestätigung ging verloren.
                None => {
                    if let Some(message) = store.find(name, key)? {
                        lock(&server.members).tell(id, ServerMessage::Posted { key, message });
                    }
                }
            }
        }
        ClientMessage::Edit { id, text } => {
            let text = check_text(&text, store.has_files(id)?)?;
            if let Some(message) = store.edit(id, name, text)? {
                let audience = check(store, message.channel, false)?;
                let edited = ServerMessage::Edited(message);
                lock(&server.members).tell_audience(&audience, edited);
            }
        }
        ClientMessage::Delete { id } => {
            if let Some(channel) = store.delete(id, name)? {
                let audience = check(store, channel, false)?;
                let deleted = ServerMessage::Deleted { channel, id };
                lock(&server.members).tell_audience(&audience, deleted);
            }
        }
        ClientMessage::Read { channel, up_to } => {
            check(store, channel, false)?;
            store.read(name, channel, up_to)?;
        }
        ClientMessage::Direct { name: wanted } => {
            let people = server.access.users()?;
            // Jemand kann gerade gelöscht worden sein, das ist kein Grund zum Trennen.
            let found = people.into_iter().find(|p| access::same(p, &wanted));
            let Some(other) = found.filter(|p| !access::same(p, name)) else {
                return Ok(());
            };
            let (channel, is_new) = store.direct(name, &other)?;
            let theirs = store.direct(&other, name)?.0;
            let members = lock(&server.members);
            members.tell(id, ServerMessage::Channel(channel.clone()));
            if is_new {
                for (member, m) in &members.all {
                    if m.peer.name == other {
                        members.tell(*member, ServerMessage::Channel(theirs.clone()));
                    } else if m.peer.name == name && *member != id {
                        members.tell(*member, ServerMessage::Channel(channel.clone()));
                    }
                }
            }
        }
        ClientMessage::SignOut => {
            let device = lock(&server.members).all.get(&id).map(|m| m.device);
            server.access.sign_out(device.ok_or("Already gone")?)?;
            return Err("Signed out".into());
        }
        ClientMessage::Report(report) => {
            if let Some(member) = lock(&server.members).all.get_mut(&id) {
                member.report = report;
            }
        }
    }
    Ok(())
}
