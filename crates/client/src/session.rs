//! Hält die Verbindung zum Server in einem eigenen Thread und baut sie nach Abbrüchen neu auf.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use audio::mic::MicSettings;
use bytes::Bytes;
use protocol::net::{Error, read_message, write_message};
use protocol::{ChannelId, ClientMessage, File, FileId, Peer, PeerId, ServerMessage};
use quinn::Connection;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::sleep;

use crate::call::{Call, Line, half_rtt_hns};
use crate::engine::SharedMic;
use crate::link::{Failure, Link, Server};
use crate::transfer::{self, Source, Step};
use crate::{AudioOptions, BadNetwork, Random, log, stats};

/// Abstand der Messwerte für den Server in Sekunden.
const REPORT_TICKS: u32 = 2;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);

pub struct Options {
    pub data: PathBuf,
    pub audio: AudioOptions,
    pub mic: MicSettings,
    /// Lautstärken anderer Personen, 1 ist unverändert.
    pub volumes: HashMap<String, f32>,
    pub bad_network: BadNetwork,
}

pub enum Event {
    /// Beginnt nach jedem Verbindungsaufbau mit `Welcome`.
    Message(ServerMessage),
    Offline(Failure),
    /// Mikrofon oder Ausgabe funktionieren nicht, das Gespräch ist beendet.
    VoiceFailed(String),
    /// Endet die Verbindung vorher, kommt zu Dateien nichts mehr.
    Upload(u64, Step<File>),
    /// Inhalt einer Datei oder ihrer Vorschau.
    Loaded(FileId, bool, Result<Vec<u8>, String>),
    Saved(FileId, Step<PathBuf>),
}

enum Command {
    Send(ClientMessage),
    Voice(Option<ChannelId>),
    /// Mikrofon und Ausgabe.
    Devices(Option<String>, Option<String>),
    Volume(String, f32),
    Retry,
    Upload(u64, String, Source),
    Cancel(u64),
    Load(FileId, bool),
    Save(FileId, PathBuf),
}

#[derive(Default)]
struct Shared {
    line: Line,
    call: Mutex<Option<Call>>,
    mic: SharedMic,
}

pub struct Session {
    commands: UnboundedSender<Command>,
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

impl Session {
    /// `on_event` läuft im Thread der Sitzung und darf nicht lange dauern.
    pub fn start(
        server: Server,
        options: Options,
        on_event: impl Fn(Event) + Send + 'static,
    ) -> Result<Self, Error> {
        // Ein Netzwerk-Thread genügt, er tut fast nichts.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (commands, receiver) = unbounded_channel();
        let shared = Arc::<Shared>::default();
        *lock(&shared.mic) = options.mic;
        let worker = Worker {
            server,
            options,
            shared: shared.clone(),
            commands: receiver,
            on_event: Box::new(on_event),
            voice: None,
            me: 0,
            peers: HashMap::new(),
        };
        let thread = std::thread::Builder::new()
            .name("netzwerk".into())
            .spawn(move || runtime.block_on(worker.run()))?;
        Ok(Self {
            commands,
            shared,
            thread,
        })
    }

    /// Geht verloren, wenn gerade keine Verbindung besteht.
    pub fn send(&self, message: ClientMessage) {
        let _ = self.commands.send(Command::Send(message));
    }

    /// Voice-Channel betreten, wechseln oder verlassen.
    pub fn set_voice(&self, channel: Option<ChannelId>) {
        let _ = self.commands.send(Command::Voice(channel));
    }

    /// Gilt sofort, auch im laufenden Gespräch.
    pub fn set_mic(&self, settings: MicSettings) {
        *lock(&self.shared.mic) = settings;
    }

    /// Wechselt die Geräte, `None` ist jeweils das Standardgerät.
    pub fn set_devices(&self, input: Option<String>, output: Option<String>) {
        let _ = self.commands.send(Command::Devices(input, output));
    }

    pub fn set_volume(&self, name: String, gain: f32) {
        let _ = self.commands.send(Command::Volume(name, gain));
    }

    /// `key` kommt in den Meldungen dazu zurück.
    pub fn upload(&self, key: u64, name: String, source: Source) {
        let _ = self.commands.send(Command::Upload(key, name, source));
    }

    pub fn cancel(&self, key: u64) {
        let _ = self.commands.send(Command::Cancel(key));
    }

    pub fn load(&self, id: FileId, preview: bool) {
        let _ = self.commands.send(Command::Load(id, preview));
    }

    pub fn save(&self, id: FileId, path: PathBuf) {
        let _ = self.commands.send(Command::Save(id, path));
    }

    /// Sofort neu verbinden, statt zu warten.
    pub fn retry(&self) {
        let _ = self.commands.send(Command::Retry);
    }

    pub fn call(&self) -> MutexGuard<'_, Option<Call>> {
        lock(&self.shared.call)
    }

    pub fn ping(&self) -> Option<Duration> {
        lock(&self.shared.line).as_ref().map(Connection::rtt)
    }

    pub fn line(&self) -> Option<stats::Line> {
        let stats = lock(&self.shared.line).as_ref()?.stats();
        let path = stats.path;
        Some(stats::Line {
            ping: path.rtt,
            lost: path.lost_packets,
            sent: path.sent_packets,
            bytes_in: stats.udp_rx.bytes,
            bytes_out: stats.udp_tx.bytes,
        })
    }

    pub fn is_running(&self) -> bool {
        !self.thread.is_finished()
    }

    /// Verabschiedet sich vom Server und wartet, bis alles beendet ist.
    pub fn close(self) {
        drop(self.commands);
        let _ = self.thread.join();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("Sitzung beschädigt")
}

struct Worker {
    server: Server,
    options: Options,
    shared: Arc<Shared>,
    commands: UnboundedReceiver<Command>,
    on_event: Box<dyn Fn(Event) + Send>,
    /// Gewünschter Voice-Channel. Bleibt über Netzabbrüche hinweg bestehen.
    voice: Option<ChannelId>,
    me: PeerId,
    peers: HashMap<PeerId, Peer>,
}

/// Die Sitzung soll enden.
struct Closed;

impl Worker {
    async fn run(mut self) {
        let _ = self.stay_connected().await;
        self.hang_up().await;
    }

    async fn stay_connected(&mut self) -> Result<(), Closed> {
        let mut delay = Duration::from_secs(1);
        // Bei jedem Versuch derselbe Grund soll das Protokoll nicht füllen.
        let mut logged = String::new();
        loop {
            let (server, data) = (&self.server, &self.options.data);
            let failure = match Link::open(server, data, None).await {
                Ok(link) => {
                    log::write("Connected");
                    logged.clear();
                    delay = Duration::from_secs(1);
                    let failure = self.talk(link).await;
                    *lock(&self.shared.line) = None;
                    failure?
                }
                Err(failure) => failure,
            };
            if failure.reason != logged {
                log::write(&format!("Offline: {}", failure.reason));
                logged.clone_from(&failure.reason);
            }
            let fatal = failure.is_final();
            if fatal {
                self.hang_up().await;
            }
            (self.on_event)(Event::Offline(failure));
            self.wait(if fatal { Duration::MAX } else { delay }).await?;
            delay = (delay * 2).min(MAX_RETRY_DELAY);
        }
    }

    /// Wartet auf den nächsten Versuch.
    async fn wait(&mut self, delay: Duration) -> Result<(), Closed> {
        let timer = sleep(delay);
        tokio::pin!(timer);
        loop {
            tokio::select! {
                _ = &mut timer => return Ok(()),
                command = self.commands.recv() => match command.ok_or(Closed)? {
                    Command::Retry => return Ok(()),
                    Command::Voice(None) => self.hang_up().await,
                    Command::Devices(input, output) => {
                        self.change_devices(input, output).await;
                    }
                    Command::Volume(name, gain) => self.change_volume(name, gain),
                    // Ohne Verbindung nicht möglich.
                    Command::Voice(Some(_))
                    | Command::Send(_)
                    | Command::Upload(..)
                    | Command::Cancel(_)
                    | Command::Load(..)
                    | Command::Save(..) => {}
                },
            }
        }
    }

    /// Bedient eine Verbindung, bis sie endet.
    async fn talk(&mut self, link: Link) -> Result<Failure, Closed> {
        let Link {
            endpoint,
            connection,
            mut send,
            mut receive,
            welcome,
        } = link;
        *lock(&self.shared.line) = Some(connection.clone());

        // Die Aufgaben enden mit dem `JoinSet`.
        let mut tasks = JoinSet::new();
        let (outbox, mut outgoing) = unbounded_channel::<ClientMessage>();
        tasks.spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if write_message(&mut send, &message).await.is_err() {
                    break;
                }
            }
        });
        let (inbox, mut incoming) = unbounded_channel::<ServerMessage>();
        let c = connection.clone();
        tasks.spawn(async move {
            loop {
                match read_message(&mut receive).await {
                    Ok(message) => {
                        if inbox.send(message).is_err() {
                            return;
                        }
                    }
                    // Meist ist die Verbindung schon beendet, dann ändert das nichts.
                    Err(_) => return c.close(0u32.into(), b"Unreadable message"),
                }
            }
        });
        tasks.spawn(read_voice(
            connection.clone(),
            self.shared.clone(),
            self.options.bad_network,
        ));

        let ServerMessage::Welcome { id: me, peers, .. } = &welcome else {
            unreachable!("von Link::open geprüft");
        };
        self.me = *me;
        self.peers = peers.iter().map(|p| (p.id, p.clone())).collect();
        (self.on_event)(Event::Message(welcome));
        if let Some(channel) = self.voice {
            let channel = Some(channel);
            let _ = outbox.send(ClientMessage::Voice { channel });
        }

        let (events, mut transfers) = unbounded_channel::<Event>();
        let mut uploads: HashMap<u64, AbortHandle> = HashMap::new();
        let mut ticks = 0u32;
        let mut check = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                message = incoming.recv() => {
                    let Some(message) = message else {
                        return Ok(connection.closed().await.into());
                    };
                    match &message {
                        ServerMessage::Peer(peer) => {
                            self.peers.insert(peer.id, peer.clone());
                            self.update_speakers();
                        }
                        ServerMessage::Left { id } => {
                            self.peers.remove(id);
                            self.update_speakers();
                        }
                        _ => {}
                    }
                    (self.on_event)(Event::Message(message));
                }
                Some(event) = transfers.recv() => {
                    if let Event::Upload(key, Step::Done(_) | Step::Failed(_)) = &event {
                        uploads.remove(key);
                    }
                    (self.on_event)(event);
                }
                command = self.commands.recv() => match command {
                    None => {
                        connection.close(0u32.into(), b"");
                        endpoint.wait_idle().await;
                        return Err(Closed);
                    }
                    Some(Command::Retry) => {}
                    Some(Command::Send(message)) => {
                        let _ = outbox.send(message);
                    }
                    Some(Command::Devices(input, output)) => {
                        self.change_devices(input, output).await;
                    }
                    Some(Command::Volume(name, gain)) => self.change_volume(name, gain),
                    Some(Command::Upload(key, name, source)) => {
                        let (c, shared) = (connection.clone(), self.shared.clone());
                        let events = events.clone();
                        let task = tasks.spawn(async move {
                            let report = |step| {
                                let _ = events.send(Event::Upload(key, step));
                            };
                            let in_call = || lock(&shared.call).is_some();
                            let progress = |percent| report(Step::Progress(percent));
                            let file = transfer::upload(c, name, source, in_call, progress);
                            report(match file.await {
                                Ok(file) => Step::Done(file),
                                Err(e) => Step::Failed(e.to_string()),
                            });
                        });
                        uploads.insert(key, task);
                    }
                    Some(Command::Cancel(key)) => {
                        if let Some(task) = uploads.remove(&key) {
                            task.abort();
                        }
                    }
                    Some(Command::Load(id, preview)) => {
                        let (c, events) = (connection.clone(), events.clone());
                        tasks.spawn(async move {
                            let data = transfer::load(c, id, preview).await;
                            let data = data.map_err(|e| e.to_string());
                            let _ = events.send(Event::Loaded(id, preview, data));
                        });
                    }
                    Some(Command::Save(id, path)) => {
                        let (c, events) = (connection.clone(), events.clone());
                        tasks.spawn(async move {
                            let report = |step| {
                                let _ = events.send(Event::Saved(id, step));
                            };
                            let progress = |percent| report(Step::Progress(percent));
                            let saved = transfer::save(c, id, &path, progress).await;
                            report(match saved {
                                Ok(()) => Step::Done(path),
                                Err(e) => Step::Failed(e.to_string()),
                            });
                        });
                    }
                    Some(Command::Voice(channel)) => {
                        let channel = match channel {
                            Some(_) if self.pick_up().await => channel,
                            _ => {
                                self.hang_up().await;
                                None
                            }
                        };
                        self.voice = channel;
                        let _ = outbox.send(ClientMessage::Voice { channel });
                    }
                },
                _ = check.tick() => {
                    if self.voice.is_some() && !self.revive().await {
                        self.voice = None;
                        let _ = outbox.send(ClientMessage::Voice { channel: None });
                    }
                    ticks += 1;
                    while tasks.try_join_next().is_some() {}
                    if ticks.is_multiple_of(REPORT_TICKS)
                        && let Some(call) = &*lock(&self.shared.call)
                    {
                        let _ = outbox.send(ClientMessage::Report(call.report()));
                    }
                }
            }
        }
    }

    fn update_speakers(&self) {
        let channel = self.peers.get(&self.me).and_then(|p| p.voice);
        let volume = |p: &Peer| *self.options.volumes.get(&p.name).unwrap_or(&1.0);
        let speakers: Vec<_> = self
            .peers
            .values()
            .filter(|p| p.id != self.me && channel.is_some() && p.voice == channel)
            .map(|p| (p.id, volume(p)))
            .collect();
        if let Some(call) = &mut *lock(&self.shared.call) {
            call.set_speakers(&speakers);
        }
    }

    fn change_volume(&mut self, name: String, gain: f32) {
        self.options.volumes.insert(name, gain);
        self.update_speakers();
    }

    /// Im Gespräch entsteht dabei eine kurze Pause. Scheitert der Neustart, räumt die
    /// regelmäßige Prüfung auf.
    async fn change_devices(&mut self, input: Option<String>, output: Option<String>) {
        (self.options.audio.input, self.options.audio.output) = (input, output);
        if lock(&self.shared.call).is_some() {
            self.restart_audio().await;
        }
    }

    /// Öffnet Mikrofon und Ausgabe, falls noch nicht geschehen. `false`, wenn das nicht geht.
    async fn pick_up(&mut self) -> bool {
        if lock(&self.shared.call).is_some() {
            return true;
        }
        let audio = self.options.audio.clone();
        let line = self.shared.line.clone();
        let mic = self.shared.mic.clone();
        let call = tokio::task::spawn_blocking(move || Call::start(&audio, line, mic)).await;
        match call {
            Ok(Ok(call)) => {
                *lock(&self.shared.call) = Some(call);
                true
            }
            Ok(Err(e)) => {
                (self.on_event)(Event::VoiceFailed(e.to_string()));
                false
            }
            Err(e) => {
                (self.on_event)(Event::VoiceFailed(e.to_string()));
                false
            }
        }
    }

    /// Startet die Audiogeräte neu, wenn eines verschwunden ist, etwa beim Umstecken.
    async fn revive(&mut self) -> bool {
        let running = lock(&self.shared.call)
            .as_ref()
            .is_some_and(|c| c.engine().is_running());
        if running {
            return true;
        }
        self.restart_audio().await
    }

    async fn restart_audio(&mut self) -> bool {
        self.stop_audio().await;
        let started = self.pick_up().await;
        self.update_speakers();
        started
    }

    async fn hang_up(&mut self) {
        self.voice = None;
        self.stop_audio().await;
    }

    async fn stop_audio(&mut self) {
        let call = lock(&self.shared.call).take();
        if let Some(call) = call {
            let _ = tokio::task::spawn_blocking(move || call.stop()).await;
        }
    }
}

async fn read_voice(connection: Connection, shared: Arc<Shared>, bad: BadNetwork) {
    let mut random = Random::SEEDED;
    while let Ok(datagram) = connection.read_datagram().await {
        if bad.loss_percent > 0 && random.below(100) < bad.loss_percent {
            continue;
        }
        if bad.jitter_ms == 0 {
            receive(&connection, &shared, &datagram);
            continue;
        }
        let delay = Duration::from_micros(random.below(bad.jitter_ms * 1000) as u64);
        let (connection, shared) = (connection.clone(), shared.clone());
        tokio::spawn(async move {
            sleep(delay).await;
            receive(&connection, &shared, &datagram);
        });
    }
}

fn receive(connection: &Connection, shared: &Shared, datagram: &Bytes) {
    if let Some(call) = &mut *lock(&shared.call) {
        call.receive(datagram, half_rtt_hns(connection));
    }
}
