//! Hält die Verbindung zum Server in einem eigenen Thread und baut sie nach Abbrüchen neu auf.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use audio::mic::MicSettings;
use bytes::Bytes;
use protocol::net::{Error, read_message, write_message};
use protocol::{ChannelId, ClientMessage, File, FileId, Peer, PeerId, ServerMessage, Silence};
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
/// Ab dann steht im Protokoll, dass die Geräte lange brauchten.
const SLOW_START: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);

pub struct Options {
    pub data: PathBuf,
    pub audio: AudioOptions,
    pub mic: MicSettings,
    /// Lautstärken anderer Personen, 1 ist unverändert.
    pub volumes: HashMap<String, f32>,
    /// Niemanden hören, das Gespräch läuft weiter.
    pub output_muted: bool,
    pub bad_network: BadNetwork,
}

pub enum Event {
    /// Beginnt nach jedem Verbindungsaufbau mit `Welcome`.
    Message(ServerMessage),
    Offline(Failure),
    /// Für diesen Voice-Channel starten gerade die Audiogeräte, `None`: nicht mehr.
    Joining(Option<ChannelId>),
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
    MuteOutput(bool),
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
            opening: None,
            outdated: false,
            announced: None,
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

    pub fn mute_output(&self, muted: bool) {
        let _ = self.commands.send(Command::MuteOutput(muted));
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
    /// Die Audiogeräte, solange sie noch starten, und ob inzwischen andere gewählt wurden.
    opening: Option<Opening>,
    outdated: bool,
    /// Was der Server dieser Verbindung zuletzt über `voice` erfahren hat.
    announced: Option<ChannelId>,
    me: PeerId,
    peers: HashMap<PeerId, Peer>,
}

/// Die Sitzung soll enden.
struct Closed;

impl Worker {
    async fn run(mut self) {
        let _ = self.stay_connected().await;
        self.hang_up();
        if self.opening.is_some() {
            let result = opened(&mut self.opening).await;
            self.audio_opened(result);
        }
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
                self.hang_up();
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
                result = opened(&mut self.opening) => self.audio_opened(result),
                command = self.commands.recv() => match command.ok_or(Closed)? {
                    Command::Retry => return Ok(()),
                    Command::Voice(None) => self.hang_up(),
                    Command::Devices(input, output) => self.change_devices(input, output),
                    Command::Volume(name, gain) => self.change_volume(name, gain),
                    Command::MuteOutput(muted) => self.change_output(muted),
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
        self.announced = None;
        // Vor dem Beitritt, damit die anderen es von Anfang an richtig sehen.
        let _ = outbox.send(ClientMessage::Silence(Silence {
            microphone: lock(&self.shared.mic).muted,
            output: self.options.output_muted,
        }));
        self.announce(&outbox);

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
                    let joined = matches!(&message, ServerMessage::Peer(p)
                        if p.id == self.me && p.voice == self.voice && self.opening.is_none());
                    (self.on_event)(Event::Message(message));
                    if joined {
                        (self.on_event)(Event::Joining(None));
                    }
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
                    Some(Command::Devices(input, output)) => self.change_devices(input, output),
                    Some(Command::Volume(name, gain)) => self.change_volume(name, gain),
                    Some(Command::MuteOutput(muted)) => self.change_output(muted),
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
                        self.choose_voice(channel);
                        self.announce(&outbox);
                    }
                },
                result = opened(&mut self.opening) => {
                    self.audio_opened(result);
                    self.announce(&outbox);
                }
                _ = check.tick() => {
                    self.revive();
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
        let volume = |p: &Peer| match self.options.output_muted {
            true => 0.0,
            false => *self.options.volumes.get(&p.name).unwrap_or(&1.0),
        };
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

    fn change_output(&mut self, muted: bool) {
        self.options.output_muted = muted;
        self.update_speakers();
    }

    fn change_volume(&mut self, name: String, gain: f32) {
        self.options.volumes.insert(name, gain);
        self.update_speakers();
    }

    /// Im Gespräch entsteht dabei eine kurze Pause.
    fn change_devices(&mut self, input: Option<String>, output: Option<String>) {
        (self.options.audio.input, self.options.audio.output) = (input, output);
        if self.opening.is_some() {
            self.outdated = true;
        } else if lock(&self.shared.call).is_some() {
            self.open_audio();
        }
    }

    /// Betreten, wechseln oder verlassen.
    fn choose_voice(&mut self, channel: Option<ChannelId>) {
        if channel.is_none() {
            return self.hang_up();
        }
        self.voice = channel;
        if self.opening.is_some() {
            (self.on_event)(Event::Joining(channel));
        } else if lock(&self.shared.call).is_none() {
            self.open_audio();
        }
    }

    /// Sagt dem Server, in welchem Voice-Channel man ist. Während die Geräte starten, erfährt
    /// er nur vom Verlassen: Vorher könnte man niemanden hören.
    fn announce(&mut self, outbox: &UnboundedSender<ClientMessage>) {
        let ready = self.opening.is_none() || self.voice.is_none();
        if ready && self.voice != self.announced {
            self.announced = self.voice;
            let channel = self.voice;
            let _ = outbox.send(ClientMessage::Voice { channel });
        }
    }

    /// Öffnet Mikrofon und Ausgabe im Hintergrund, ein laufendes Gespräch endet dabei. Ein
    /// schlafendes Funk-Headset kann mehrere Sekunden brauchen, der Chat läuft solange weiter.
    fn open_audio(&mut self) {
        let old = lock(&self.shared.call).take();
        let audio = self.options.audio.clone();
        let line = self.shared.line.clone();
        let mic = self.shared.mic.clone();
        self.outdated = false;
        self.opening = Some(tokio::task::spawn_blocking(move || {
            if let Some(old) = old {
                let _ = old.stop();
            }
            // Zum Ausprobieren, nie in der ausgelieferten App.
            if cfg!(debug_assertions)
                && let Ok(ms) = std::env::var("CRUMBLE_SLOW_AUDIO")
            {
                std::thread::sleep(Duration::from_millis(ms.parse().unwrap_or(0)));
            }
            let start = Instant::now();
            let call = Call::start(&audio, line, mic).map_err(|e| e.to_string());
            if start.elapsed() > SLOW_START {
                let seconds = start.elapsed().as_secs_f32();
                log::write(&format!("The audio devices took {seconds:.1} s to start"));
            }
            call
        }));
        (self.on_event)(Event::Joining(self.voice));
    }

    /// Die Geräte sind bereit oder nicht zu öffnen. Danach steht in `voice`, was der Server
    /// wissen soll.
    fn audio_opened(&mut self, result: Result<Call, String>) {
        if self.voice.is_none() {
            // Inzwischen wieder verlassen.
            if let Ok(call) = result {
                stop_audio(call);
            }
            return;
        }
        if self.outdated {
            *lock(&self.shared.call) = result.ok();
            return self.open_audio();
        }
        match result {
            Ok(call) => {
                *lock(&self.shared.call) = Some(call);
                self.update_speakers();
                // Sonst folgt es, sobald der Server den Beitritt bestätigt.
                if self.announced == self.voice {
                    (self.on_event)(Event::Joining(None));
                }
            }
            Err(reason) => {
                self.voice = None;
                (self.on_event)(Event::VoiceFailed(reason));
                (self.on_event)(Event::Joining(None));
            }
        }
    }

    /// Startet die Audiogeräte neu, wenn eines verschwunden ist, etwa beim Umstecken.
    fn revive(&mut self) {
        let running = lock(&self.shared.call)
            .as_ref()
            .is_some_and(|c| c.engine().is_running());
        if self.voice.is_some() && self.opening.is_none() && !running {
            self.open_audio();
        }
    }

    /// Werden die Geräte gerade geöffnet, räumt `audio_opened` sie danach weg.
    fn hang_up(&mut self) {
        self.voice = None;
        let call = lock(&self.shared.call).take();
        if let Some(call) = call {
            stop_audio(call);
        }
        (self.on_event)(Event::Joining(None));
    }
}

/// Läuft im Hintergrund zu Ende.
fn stop_audio(call: Call) {
    tokio::task::spawn_blocking(move || {
        let _ = call.stop();
    });
}

type Opening = tokio::task::JoinHandle<Result<Call, String>>;

/// Wartet auf die Geräte, ohne `opening` ewig.
async fn opened(opening: &mut Option<Opening>) -> Result<Call, String> {
    let Some(task) = opening else {
        return std::future::pending().await;
    };
    let result = task.await;
    *opening = None;
    result.unwrap_or_else(|e| Err(e.to_string()))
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
