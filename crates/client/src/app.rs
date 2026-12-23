//! Verbindet Oberfläche, Zustand und Sitzung. Läuft komplett im Thread der Oberfläche.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use audio::device::Error;
use chrono::{DateTime, Datelike, Local};
use claudecord_client::cue;
use claudecord_client::klipy;
use claudecord_client::link::{FailureKind, Server, SignedIn, sign_in};
use claudecord_client::notes;
use claudecord_client::session::{Event, Options, Session};
use claudecord_client::settings::Settings;
use claudecord_client::smilies::{self, SMILIES};
use claudecord_client::state::{Row, State};
use claudecord_client::stats::History;
use claudecord_client::update::{self, Update};
use claudecord_client::{AudioOptions, BadNetwork, log, markdown};
use protocol::look::Look;
use protocol::{
    ChannelId, ChannelKind, ClientMessage, Login, MAX_FILES, MAX_NAME, MAX_TEXT, MIN_PASSWORD,
    Message, PeerId, ServerMessage, Silence, Status, forbidden_in_name,
};
use slint::{
    ComponentHandle, Image, Model, ModelRc, SharedString, StyledText, Timer, TimerMode, VecModel,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetForegroundWindow,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};

use crate::clipboard;
use crate::editor::{self, Action};
use crate::gifs::Gifs;
use crate::media::Media;
use crate::preferences::Preferences;
use crate::profile::Profile;
use crate::single::Single;
use crate::tray::{self, TrayIcon};
use crate::{
    ChatKind, ChatRow, MainWindow, Presence, ReleaseNotes, SideKind, SideRow, Smiley, dialogs,
};

/// So oft werden Sprechanzeige und Fensterfokus geprüft, solange es nötig ist.
const TICK: Duration = Duration::from_millis(100);
/// So lange bleibt die Sprechanzeige nach dem letzten lauten Moment an, in Ticks.
const SPEAKING_TICKS: u8 = 3;
/// Ab diesem Spitzenpegel gilt jemand als sprechend, etwa -40 dBFS.
const SPEAKING_PEAK: f32 = 0.01;

/// So oft sucht die App von selbst nach einem Update, solange ihre Version nicht zum Server passt.
const UPDATE_PAUSE: Duration = Duration::from_secs(5 * 60);

pub struct App {
    pub ui: MainWindow,
    data: PathBuf,
    pub audio: AudioOptions,
    pub settings: Settings,
    pub preferences: Preferences,
    pub state: State,
    pub session: Option<Session>,
    signing_out: bool,
    /// Voice-Channel, für den gerade die Audiogeräte starten.
    joining: Option<ChannelId>,
    /// Fragt sofort nach einer neuen Version, und wann das zuletzt von selbst geschah.
    updates: Option<Sender<()>>,
    asked: Option<Instant>,
    /// Der Channel, zu dem das Schreibfeld gerade gehört, und Angefangenes in den anderen.
    shown: ChannelId,
    drafts: HashMap<ChannelId, String>,
    /// Nach dem Beenden die neue Version starten.
    restart: bool,
    side: Rc<VecModel<SideRow>>,
    pub rows: Rc<VecModel<ChatRow>>,
    pub media: Media,
    pub gifs: Gifs,
    /// Bei wem der Lautstärkeregler offen ist.
    adjusting: String,
    /// Wer gerade spricht und wie viele Ticks das noch gilt.
    speaking: Vec<(PeerId, u8)>,
    timer: Timer,
    ticks: u32,
    pub history: History,
    pub profile: Profile,
    tray: Option<TrayIcon>,
    /// Schon gezeichnete Kekse.
    pub cookies: RefCell<HashMap<Look, Image>>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Führt etwas mit der App aus. Rückrufe der Oberfläche, die währenddessen eintreffen, werden
/// auf danach verschoben.
pub fn with_app(work: impl FnOnce(&mut App) + 'static) {
    APP.with(|app| match app.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = &mut *app {
                work(app);
            }
        }
        Err(_) => {
            let _ = slint::invoke_from_event_loop({
                let work = SendInThread(work);
                move || with_app(work.take())
            });
        }
    });
}

/// Die Ereignisschleife verlangt `Send`, läuft aber im selben Thread.
struct SendInThread<T>(T);
unsafe impl<T> Send for SendInThread<T> {}
impl<T> SendInThread<T> {
    fn take(self) -> T {
        self.0
    }
}

pub fn run(
    data: PathBuf,
    mut audio: AudioOptions,
    server: Option<String>,
    single: Single,
) -> Result<(), Error> {
    let settings = Settings::load(&data);
    (audio.input, audio.output) = (settings.input.clone(), settings.output.clone());
    let ui = MainWindow::new()?;
    let (side, rows) = (Rc::<VecModel<_>>::default(), Rc::<VecModel<_>>::default());
    ui.set_side(ModelRc::from(side.clone()));
    ui.set_rows(ModelRc::from(rows.clone()));

    let last = Server::last(&data).map(|s| s.host().to_owned());
    ui.set_server(server.or(last).unwrap_or_default().into());
    ui.on_name_problem(|name| name_problem(&name).into());
    ui.on_sign_in(|server, name, password, repeated, register| {
        let login = Login {
            name: name.into(),
            password: password.into(),
            register,
        };
        with_app(move |app| app.sign_in(&server, login, &repeated));
    });
    ui.on_sign_out(|| {
        with_app(|app| {
            if !app.state.online {
                return app.show_login("");
            }
            // Weiter geht es, wenn der Server darauf die Verbindung beendet.
            app.signing_out = true;
            app.send([ClientMessage::SignOut]);
        })
    });
    ui.on_select(|id| with_app(move |app| app.select(id as u16)));
    ui.on_join(|id| {
        with_app(move |app| {
            app.ui.set_notice(Default::default());
            if let Some(session) = &app.session
                && app.state.voice() != Some(id as u16)
            {
                session.set_voice(Some(id as u16));
            }
        })
    });
    ui.on_open_friend(|name| {
        with_app(move |app| match app.state.direct(&name) {
            Some(chat) => app.select(chat.info.id),
            None => {
                let request = app.state.open_direct(&name);
                app.send(request);
            }
        })
    });
    ui.on_pick_status(|presence| {
        with_app(move |app| {
            let status = Status::ALL
                .into_iter()
                .find(|s| shown(Some(*s)) == presence);
            app.send(status.map(ClientMessage::Status));
        })
    });
    ui.on_leave(|| with_app(|app| app.with_session(|s| s.set_voice(None))));
    ui.on_toggle_mute(|| {
        with_app(|app| {
            app.settings.mic.muted = !app.settings.mic.muted;
            app.ui.set_muted(app.settings.mic.muted);
            app.mic_changed();
            app.tell_silence();
        })
    });
    ui.on_toggle_output(|| {
        with_app(|app| {
            let muted = !app.settings.output_muted;
            app.settings.output_muted = muted;
            app.ui.set_output_muted(muted);
            app.with_session(|s| s.mute_output(muted));
            app.tell_silence();
        })
    });
    ui.on_toggle_volume(|name| {
        with_app(move |app| {
            app.adjusting = match app.adjusting == name.as_str() {
                true => String::new(),
                false => name.into(),
            };
            app.show_side();
        })
    });
    ui.on_volume(|name, percent| {
        with_app(move |app| {
            app.settings.set_volume(&name, percent as u16);
            app.with_session(|s| s.set_volume(name.into(), percent as f32 / 100.0));
            app.show_side();
        })
    });
    ui.on_volume_done(|| with_app(|app| app.save_settings()));
    crate::preferences::connect(&ui);
    crate::editor::connect(&ui);
    connect_editor(&ui);
    let media = crate::media::connect(&ui);
    let gifs = crate::gifs::connect(&ui);
    crate::statistics::connect(&ui);
    let profile = crate::profile::connect(&ui);
    ui.on_retry(|| with_app(|app| app.with_session(Session::retry)));
    ui.on_load_older(|| {
        with_app(|app| {
            let request = app.state.load_older();
            app.send(request);
        })
    });
    let weak = ui.as_weak();
    ui.on_submit(move |id, text| {
        let fits = text.trim().len() <= MAX_TEXT;
        let Some(ui) = weak.upgrade() else {
            return false;
        };
        let failed = id == 0 && ui.get_has_failed();
        let too_many = id == 0 && ui.get_attachments().row_count() > MAX_FILES;
        let offline = id != 0 && !ui.get_online();
        with_app(move |app| match () {
            _ if !fits => app.ui.set_notice("The message is too long.".into()),
            _ if failed => app.ui.set_notice("Remove the failed file first.".into()),
            _ if too_many => {
                let text =
                    format!("A message can have up to {MAX_FILES} files. Remove some first.");
                app.ui.set_notice(text.into());
            }
            _ if offline => {
                let text = "Not saved, there is no connection. Try again in a moment.";
                app.ui.set_notice(text.into());
            }
            _ => app.submit(id as i64, &text),
        });
        fits && !failed && !too_many && !offline
    });
    ui.on_start_edit(|id| {
        with_app(move |app| {
            let message = app.state.current().and_then(|c| c.message(id as i64));
            if let Some(message) = message {
                app.ui.invoke_begin_edit(id, message.text.as_str().into());
            }
        })
    });
    ui.on_edit_last(|| {
        with_app(|app| {
            // Ein GIF hat keinen Text zum Bearbeiten.
            let last = app.state.last_own();
            if let Some(m) = last.filter(|m| klipy::parse(&m.text).is_none()) {
                app.ui
                    .invoke_begin_edit(m.id as i32, m.text.as_str().into());
            }
        })
    });
    ui.on_delete(|id| {
        with_app(move |app| {
            if app.state.online {
                let request = app.state.change(id as i64, None);
                app.send([request]);
            } else {
                let text = "Not deleted, there is no connection.";
                app.ui.set_notice(text.into());
            }
        });
    });

    ui.set_version(update::VERSION.into());
    ui.set_premium(settings.premium().into());
    ui.on_redeem(|key| {
        with_app(move |app| {
            app.settings.premium_key = key.trim().into();
            app.save_settings();
            app.ui.set_premium(app.settings.premium().into());
            app.show_side();
        })
    });
    ui.on_show_log(|| {
        if let Some(path) = log::path() {
            dialogs::reveal(&path);
        }
    });
    ui.on_restart(|| {
        with_app(|app| {
            app.restart = true;
            let _ = slint::quit_event_loop();
        })
    });

    let mut app = App {
        ui: ui.clone_strong(),
        data,
        audio,
        settings,
        preferences: Preferences::default(),
        state: State::default(),
        session: None,
        signing_out: false,
        joining: None,
        updates: None,
        asked: None,
        shown: 0,
        drafts: HashMap::new(),
        restart: false,
        side,
        rows,
        media,
        gifs,
        adjusting: String::new(),
        speaking: Vec::new(),
        timer: Timer::default(),
        ticks: 0,
        history: History::default(),
        profile,
        tray: TrayIcon::new(&ui),
        cookies: RefCell::default(),
    };
    app.show_notes(notes::BUILT_IN, None);
    app.greet_new_version();
    app.connect();
    APP.set(Some(app));
    let ask = update::watch(|update| {
        let _ = slint::invoke_from_event_loop(move || with_app(|app| app.show_update(update)));
    });
    ui.on_check_update(|| {
        with_app(|app| {
            if app.ask_for_update() {
                app.ui.set_checking(true);
            }
        })
    });
    with_app(|app| app.updates = Some(ask));
    ui.run()?;
    if let Some(mut app) = APP.take() {
        app.stop_preview();
        if let Some(session) = app.session {
            session.close();
        }
        if app.restart {
            // Sonst hielte sich die neue Version für den zweiten Start.
            drop(single);
            let args = std::env::args_os().skip(1);
            Command::new(std::env::current_exe()?).args(args).spawn()?;
        }
    }
    Ok(())
}

impl App {
    /// `false`, wenn schon ein Update eingespielt ist. Dann hört niemand mehr zu.
    fn ask_for_update(&self) -> bool {
        self.updates
            .as_ref()
            .is_some_and(|ask| ask.send(()).is_ok())
    }

    fn show_update(&self, update: Update) {
        let ready = matches!(update, Update::Ready(..));
        let has_notes = match &update {
            Update::Ready(version, notes) => self.show_notes(notes, Some(version)),
            _ => false,
        };
        let is_news = ready || matches!(update, Update::Failed(..));
        let text = match update {
            Update::Ready(version, _) => format!("Crumble {version} is ready"),
            Update::Failed(version, reason) => {
                let reason = reason.trim_end_matches('.');
                format!("Cannot install Crumble {version}: {reason}")
            }
            Update::Latest => "You have the latest version".into(),
            Update::Unknown(reason) => format!("Cannot check for updates: {reason}"),
        };
        // Der Hinweis über dem Chat nur, wenn es wirklich eine neue Version gibt.
        if is_news {
            self.ui.set_update_text(text.clone().into());
            self.ui.set_update_has_notes(has_notes);
        }
        self.ui.set_update_note(text.into());
        self.ui.set_update_ready(ready);
        self.ui.set_checking(false);
    }

    /// Füllt die Seite mit den Neuerungen. `next` ist die Version nach dem Neustart. `false`, wenn
    /// der Text keine enthält, dann bleibt die Seite, wie sie ist.
    fn show_notes(&self, text: &str, next: Option<&str>) -> bool {
        let releases = notes::parse(text);
        let releases: Vec<_> = releases
            .iter()
            .map(|release| {
                let state = match release.version {
                    update::VERSION => "Installed",
                    version if Some(version) == next => "After the restart",
                    _ => "",
                };
                let changes: Vec<SharedString> =
                    release.changes.iter().map(|c| (*c).into()).collect();
                ReleaseNotes {
                    version: release.version.into(),
                    state: state.into(),
                    changes: ModelRc::new(VecModel::from(changes)),
                }
            })
            .collect();
        let found = !releases.is_empty();
        if found {
            self.ui
                .set_release_notes(ModelRc::new(VecModel::from(releases)));
        }
        found
    }

    /// Weist nach einem Update einmal auf die Neuerungen hin, nicht beim allerersten Start.
    fn greet_new_version(&mut self) {
        if self.settings.version == update::VERSION {
            return;
        }
        self.settings.version = update::VERSION.into();
        self.save_settings();
        if matches!(Server::load(&self.data), Ok(Some(_))) {
            let text = format!("Crumble was updated to {}", update::VERSION);
            self.ui.set_update_text(text.into());
            self.ui.set_update_has_notes(true);
        }
    }

    /// Startet die Sitzung, wenn dieses Gerät angemeldet ist.
    fn connect(&mut self) {
        let volumes = self.settings.volumes.iter();
        let options = Options {
            data: self.data.clone(),
            audio: self.audio.clone(),
            mic: self.settings.mic,
            volumes: volumes
                .map(|(name, percent)| (name.clone(), *percent as f32 / 100.0))
                .collect(),
            output_muted: self.settings.output_muted,
            bad_network: BadNetwork::default(),
        };
        let session = match Server::load(&self.data) {
            Ok(None) => return,
            Ok(Some(server)) => {
                self.ui.set_server(server.host().into());
                Session::start(server, options, |event| {
                    let _ =
                        slint::invoke_from_event_loop(move || with_app(|app| app.handle(event)));
                })
            }
            Err(e) => Err(e),
        };
        match session {
            Ok(session) => {
                self.session = Some(session);
                self.ui.set_registered(true);
                self.ui.set_status("Connecting …".into());
                self.ui.invoke_reset_chat();
            }
            Err(e) => self.ui.set_login_error(e.to_string().into()),
        }
    }

    /// Zurück zur Anmeldung.
    fn show_login(&mut self, reason: &str) {
        self.close_settings();
        self.ui.set_premium_open(false);
        self.ui.set_stats_open(false);
        self.ui.set_notes_open(false);
        self.ui.set_profile_open(false);
        self.signing_out = false;
        self.joining = None;
        Server::forget(&self.data);
        if let Some(session) = self.session.take() {
            // Wartet auf den Server, das soll das Fenster nicht aufhalten.
            std::thread::spawn(move || session.close());
        }
        self.close_viewer();
        self.media.clear();
        self.state = State::default();
        self.speaking.clear();
        self.show(Scroll::Follow);
        self.drafts.clear();
        self.media.clear();
        self.ui.set_login_note(Default::default());
        self.ui.set_login_error(reason.into());
        self.ui.set_registered(false);
    }

    fn sign_in(&mut self, server: &str, login: Login, repeated: &str) {
        self.ui.set_login_error(Default::default());
        self.ui.set_login_note(Default::default());
        let server = server.parse::<Server>();
        let problem = if let Err(e) = &server {
            e.to_string()
        } else if login.name.trim().is_empty() || login.password.is_empty() {
            "Please enter a username and password".into()
        } else if login.register && !name_problem(&login.name).is_empty() {
            // Steht schon unter dem Feld.
            return;
        } else if login.register && login.password.len() < MIN_PASSWORD {
            format!("The password needs at least {MIN_PASSWORD} characters")
        } else if login.register && login.password != repeated {
            "The two passwords do not match".into()
        } else {
            String::new()
        };
        if !problem.is_empty() {
            return self.ui.set_login_error(problem.into());
        }
        let Ok(server) = server else { return };
        self.ui.set_busy(true);
        let data = self.data.clone();
        std::thread::spawn(move || {
            let result = sign_in(server, &data, login);
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    app.ui.set_busy(false);
                    match result {
                        Ok(SignedIn::Yes) => app.connect(),
                        Ok(SignedIn::Pending(note)) => {
                            app.ui.set_login_note(format!("{note}.").into());
                            app.ui.set_registering(false);
                        }
                        Err(e) => app.ui.set_login_error(e.to_string().into()),
                    }
                })
            });
        });
    }

    pub fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.data) {
            let text = format!("Settings not saved: {e}");
            self.ui.set_notice(text.into());
        }
    }

    /// Ohne Verbindung holt die Sitzung es beim nächsten Verbinden nach.
    fn tell_silence(&self) {
        self.send(Some(ClientMessage::Silence(Silence {
            microphone: self.settings.mic.muted,
            output: self.settings.output_muted,
        })));
    }

    pub fn with_session(&self, work: impl FnOnce(&Session)) {
        if let Some(session) = &self.session {
            work(session);
        }
    }

    pub fn send(&self, messages: impl IntoIterator<Item = ClientMessage>) {
        self.with_session(|session| messages.into_iter().for_each(|m| session.send(m)));
    }

    fn handle(&mut self, event: Event) {
        let mut scroll = Scroll::Follow;
        match event {
            Event::Message(ServerMessage::PasswordChanged(error)) => {
                return match error {
                    Some(error) => self.show_password_result(&error, ""),
                    None => self.show_password_result("", "Your password has been changed."),
                };
            }
            Event::Upload(key, step) => return self.upload_step(key, step),
            Event::Loaded(id, preview, data) => return self.loaded(id, preview, data),
            Event::Saved(id, step) => return self.save_step(id, step),
            Event::Message(message) => {
                let connected = matches!(message, ServerMessage::Welcome { .. });
                if let ServerMessage::Deleted { id, .. } = &message {
                    let old = self.state.current().and_then(|c| c.message(*id));
                    let files = old.map_or(Vec::new(), |m| m.files.clone());
                    self.forget_files(&files);
                }
                let new_look = matches!(message, ServerMessage::Look { .. });
                scroll = match &message {
                    ServerMessage::History { before: None, .. } => Scroll::End,
                    ServerMessage::History { .. } => Scroll::Keep(self.rows.row_count()),
                    _ => Scroll::Follow,
                };
                self.state.active = is_in_foreground();
                if let ServerMessage::Posted { message, .. } = &message
                    && message.author != self.state.name
                    && !self.state.active
                    && self.state.status() != Some(Status::Busy)
                {
                    flash();
                }
                let company = self.state.company();
                let requests = self.state.apply(message);
                self.send(requests);
                if connected {
                    self.restart_transfers();
                }
                let cue = self.state.cue(company);
                if let Some(cue) = cue.filter(|_| !self.settings.output_muted) {
                    cue::play(cue, &self.audio);
                }
                if new_look && self.ui.get_profile_open() {
                    self.show_profile();
                }
            }
            Event::Offline(_) if self.signing_out => return self.show_login(""),
            Event::Offline(failure) if failure.kind == FailureKind::SignedOut => {
                return self.show_login(&failure.reason);
            }
            Event::Offline(failure) => {
                self.state.go_offline();
                self.stop_saves();
                // Vielleicht gibt es die passende Version schon.
                let recently = self.asked.is_some_and(|t| t.elapsed() < UPDATE_PAUSE);
                if failure.kind == FailureKind::Version && !recently {
                    self.asked = Some(Instant::now());
                    self.ask_for_update();
                }
                if self.ui.get_password_busy() {
                    self.show_password_result("The connection was lost. Please try again", "");
                }
                self.ui.set_status(match failure.is_final() {
                    true => failure.reason.into(),
                    false => format!("{}. Trying again …", failure.reason).into(),
                });
            }
            Event::Joining(channel) => self.joining = channel,
            Event::VoiceFailed(reason) => {
                log::write(&format!("Audio error: {reason}"));
                self.ui.set_notice(format!("Audio error: {reason}").into());
            }
        }
        self.show(scroll);
    }

    fn select(&mut self, id: u16) {
        let changed = self.state.selected != id;
        self.state.active = true;
        let requests = self.state.select(id);
        self.send(requests);
        self.show(if changed { Scroll::End } else { Scroll::Follow });
        self.ui.invoke_reset_chat();
    }

    fn submit(&mut self, editing: i64, text: &str) {
        self.ui.set_notice(Default::default());
        if editing != 0 {
            let old = self.state.current().and_then(|c| c.message(editing));
            let text = text.trim();
            let allowed = |m: &Message| !text.is_empty() || !m.files.is_empty();
            if old.is_some_and(|m| m.text != text && allowed(m)) {
                let text = text.to_owned();
                let request = self.state.change(editing, Some(text));
                self.send([request]);
            }
            return;
        }
        let key = RandomState::new().build_hasher().finish() as i64;
        let now = Local::now().timestamp_millis();
        if self
            .state
            .post(text, self.media.has_attachments(), key, now)
        {
            // Ohne Verbindung sendet der Zustand sie nach der nächsten Anmeldung.
            self.queue_attachments(key);
            self.show(Scroll::End);
        }
    }

    /// Sendet etwas sofort. Das Schreibfeld und seine Anhänge bleiben, wie sie sind.
    pub fn post_now(&mut self, text: &str) {
        self.ui.set_notice(Default::default());
        let key = RandomState::new().build_hasher().finish() as i64;
        let now = Local::now().timestamp_millis();
        if self.state.post(text, false, key, now) {
            let post = self.state.complete(key, Vec::new());
            if self.state.online {
                self.send(post);
            }
            self.show(Scroll::End);
        }
    }

    /// Angefangenes bleibt in seinem Channel.
    fn switch_draft(&mut self) {
        let new = self.state.selected;
        let old = std::mem::replace(&mut self.shown, new);
        let text = self.ui.invoke_draft();
        self.drafts.insert(old, text.into());
        self.media.switch(old, new);
        let text = self.drafts.remove(&new).unwrap_or_default();
        self.ui.invoke_show_draft(text.into());
        self.show_attachments();
    }

    /// Legt eine nicht gesendete Nachricht in einen Channel, der gerade nicht zu sehen ist.
    pub fn put_back(&mut self, channel: ChannelId, text: String) {
        let draft = self.drafts.entry(channel).or_default();
        *draft = match text.is_empty() || draft.is_empty() {
            true => text + draft,
            false => format!("{text}\n{draft}"),
        };
    }

    pub fn show_follow(&mut self) {
        self.show(Scroll::Follow);
    }

    /// Bringt die Oberfläche auf den aktuellen Stand. Geändert werden nur betroffene Zeilen.
    fn show(&mut self, scroll: Scroll) {
        if self.shown != self.state.selected {
            self.switch_draft();
        }
        let (ui, state) = (&self.ui, &self.state);
        ui.set_online(state.online);
        ui.set_presence(shown(state.status()));
        ui.set_name(state.name.as_str().into());
        ui.set_cookie(self.cookie_of(&state.name));
        let voice = state
            .channels
            .iter()
            .find(|c| Some(c.info.id) == self.joining.or(state.voice()));
        ui.set_voice_channel(voice.map_or("", |c| &c.info.name).into());
        if self.joining.is_some() {
            ui.set_voice_status("Connecting…".into());
        }
        if let Some(tray) = &mut self.tray {
            tray.show(tray::look(&self.state));
        }
        self.show_side();
        self.show_preview();

        let (ui, state) = (&self.ui, &self.state);
        let (at_end, at_start) = (ui.get_at_end(), ui.get_at_start());
        let current = state.current();
        let name = current.map_or("", |c| &c.info.name);
        if ui.get_channel() != name {
            ui.set_channel(name.into());
            self.show_hint();
        }
        ui.set_direct(current.is_some_and(|c| c.info.kind == ChannelKind::Direct));
        ui.set_loaded(current.is_some_and(|c| c.loaded));
        let today = Local::now();
        let rows = current.map_or(Vec::new(), |c| c.rows(&state.name, day_number));
        let rows = rows.iter().flat_map(|row| self.chat_rows(row, today));
        let rows = rows.collect();
        sync(&self.rows, rows);
        match scroll {
            Scroll::End => ui.invoke_show_end(),
            Scroll::Follow if at_end => ui.invoke_show_end(),
            // Die Liste hält ihre Position selbst, nur ganz oben nicht. Dann bleibt so
            // wenigstens sichtbar, was dort stand.
            Scroll::Keep(before) if at_start => {
                let added = self.rows.row_count().saturating_sub(before);
                ui.invoke_keep_in_view(added as i32);
            }
            Scroll::Follow | Scroll::Keep(_) => {}
        }
        self.update_timer();
    }

    pub fn show_side(&self) {
        let state = &self.state;
        let mut side = Vec::new();
        let heading = |name: &str| SideRow {
            kind: SideKind::Heading,
            name: name.into(),
            ..Default::default()
        };
        for (kind, title) in [(ChannelKind::Text, "Text"), (ChannelKind::Voice, "Voice")] {
            side.push(heading(title));
            for channel in state.channels.iter().filter(|c| c.info.kind == kind) {
                let id = channel.info.id;
                let is_text = kind == ChannelKind::Text;
                side.push(SideRow {
                    kind: if is_text {
                        SideKind::Text
                    } else {
                        SideKind::Voice
                    },
                    id: id as i32,
                    name: channel.info.name.as_str().into(),
                    selected: match is_text {
                        true => id == state.selected,
                        false => Some(id) == self.joining.or(state.voice()),
                    },
                    unread: is_text && channel.is_unread(),
                    ..Default::default()
                });
                let inside = state.peers.values().filter(|p| p.voice == Some(id));
                for p in inside {
                    let adjustable = p.id != state.me;
                    let member = SideRow {
                        kind: SideKind::Member,
                        name: p.name.as_str().into(),
                        cookie: self.cookie_of(&p.name),
                        speaking: self.is_speaking(p.id),
                        muted: p.silence.microphone,
                        output_muted: p.silence.output,
                        selected: adjustable && p.name == self.adjusting,
                        adjustable,
                        percent: match adjustable {
                            true => self.settings.volume(&p.name) as i32,
                            false => 100,
                        },
                        ..Default::default()
                    };
                    let slider = member.selected.then(|| SideRow {
                        kind: SideKind::Volume,
                        name: member.name.clone(),
                        percent: member.percent,
                        ..Default::default()
                    });
                    side.push(member);
                    side.extend(slider);
                }
            }
        }
        if self.settings.premium().is_empty() {
            side.push(SideRow {
                kind: SideKind::Premium,
                ..Default::default()
            });
        }
        if !state.people.is_empty() {
            side.push(heading("Friends"));
        }
        for name in &state.people {
            let chat = state.direct(name);
            side.push(SideRow {
                kind: SideKind::Friend,
                name: name.as_str().into(),
                cookie: self.cookie_of(name),
                presence: shown(state.status_of(name)),
                selected: chat.is_some_and(|c| c.info.id == state.selected),
                unread: chat.is_some_and(|c| c.is_unread()),
                ..Default::default()
            });
        }
        sync(&self.side, side);
        self.ui.set_speaking(self.is_speaking(state.me));
    }

    fn is_speaking(&self, id: PeerId) -> bool {
        self.speaking.iter().any(|(other, _)| *other == id)
    }

    /// Eine Nachricht braucht mehrere Zeilen, wenn sie Überschriften oder Dateien enthält.
    fn chat_rows(&self, source: &Row, today: DateTime<Local>) -> Vec<ChatRow> {
        let (author, text, sent, head) = match source {
            Row::Day(sent) => {
                return vec![ChatRow {
                    kind: ChatKind::Day,
                    time: day_name(*sent, today).into(),
                    ..Default::default()
                }];
            }
            Row::New => {
                return vec![ChatRow {
                    kind: ChatKind::New,
                    ..Default::default()
                }];
            }
            Row::Message { message: m, head } => (&m.author[..], &m.text[..], m.sent, *head),
            Row::Pending {
                text, sent, head, ..
            } => (&self.state.name[..], *text, *sent, *head),
        };
        let message = match source {
            Row::Message { message, .. } => Some(message),
            _ => None,
        };
        let row = ChatRow {
            kind: message.map_or(ChatKind::Pending, |_| ChatKind::Message),
            id: message.map_or(0, |m| m.id as i32),
            author: author.into(),
            cookie: self.cookie_of(author),
            time: local(sent).format("%H:%M").to_string().into(),
            plain: text.into(),
            own: author == self.state.name,
            ..Default::default()
        };
        let gif = klipy::parse(text).map(|picture| self.media.gif_row(&row, &picture));
        let blocks = markdown::blocks(if gif.is_some() { "" } else { text });
        let texts = blocks.iter().map(|block| ChatRow {
            // Unlesbar ist es nie, aber dann lieber roh als gar nicht.
            text: StyledText::from_markdown(&block.markdown)
                .unwrap_or_else(|_| StyledText::from_plain_text(text)),
            heading: block.heading as i32,
            ..row.clone()
        });
        let files = match source {
            Row::Message { message, .. } => self.media.rows(&row, &message.files),
            Row::Pending { files: [], key, .. } => self.media.queued_rows(&row, *key),
            Row::Pending { files, .. } => self.media.rows(&row, files),
            _ => Vec::new(),
        };
        let mut rows: Vec<_> = match gif {
            Some(gif) => [gif].into_iter().chain(files).collect(),
            None if text.is_empty() && !files.is_empty() => files,
            None => texts.chain(files).collect(),
        };
        let last = rows.len() - 1;
        for (i, row) in rows.iter_mut().enumerate() {
            row.first = i == 0;
            row.last = i == last;
            row.head = head && i == 0;
            row.edited = i == last && message.is_some_and(|m| m.edited);
        }
        rows
    }

    /// Das Fenster steht, ab jetzt gibt es das formatierte Schreibfeld.
    pub fn editor_ready(&mut self) {
        self.ui.set_rich_available(true);
        self.ui.invoke_place_editor();
        self.show_hint();
    }

    pub fn editor_height(&mut self, pixels: i32) {
        let scale = self.ui.window().scale_factor();
        self.ui.set_rich_height(pixels as f32 / scale);
    }

    pub fn show_format(&mut self) {
        if let Some(format) = editor::current_format() {
            self.ui.set_format(format);
        }
    }

    fn show_hint(&self) {
        let channel = self.state.current();
        let mark = match channel.map(|c| c.info.kind) {
            Some(ChannelKind::Direct) => "",
            _ => "#",
        };
        let name = channel.map_or("", |c| &c.info.name);
        editor::set_hint(&format!("Message {mark}{name}"));
    }

    pub fn submit_editor(&mut self) {
        if let Some(text) = editor::read() {
            self.ui.invoke_submit_text(text.trim().into());
        }
    }

    /// Der Timer läuft nur im Gespräch, solange der offene Channel ungelesen ist oder die
    /// Messwerte offen sind. Sonst braucht die App im Leerlauf keine Rechenzeit.
    pub fn update_timer(&mut self) {
        let unread = self.state.current().is_some_and(|c| c.is_unread());
        let needed = self.state.voice().is_some() || unread || self.ui.get_stats_open();
        if needed && !self.timer.running() {
            let tick = || with_app(App::tick);
            self.timer.start(TimerMode::Repeated, TICK, tick);
        } else if !needed {
            self.timer.stop();
            // Danach fehlt ein Stück, ein Durchschnitt darüber wäre falsch.
            self.history = History::default();
        }
    }

    fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
        let request = self.state.set_active(is_in_foreground());
        if request.is_some() {
            self.send(request);
            self.show(Scroll::Follow);
        }

        let mut loud = Vec::new();
        let mut status = None;
        if let Some(session) = &self.session
            && let Some(call) = &*session.call()
        {
            if call.engine().is_talking() {
                loud.push(self.state.me);
            }
            let mut latency = 0;
            for (id, stats, _) in call.speakers() {
                if stats.take_peak() > SPEAKING_PEAK {
                    loud.push(id);
                }
                latency = latency.max(stats.latency.load(Relaxed));
            }
            if self.ticks.is_multiple_of(10) {
                let ping = session.ping().unwrap_or_default().as_millis();
                status = Some(match latency {
                    0 => format!("Ping {ping} ms"),
                    _ => format!("Latency {} ms, ping {ping} ms", latency / 10_000),
                });
            }
        }
        if self.ticks.is_multiple_of(10) {
            if let Some(session) = &self.session {
                let line = session.line();
                self.history.sample(line, session.call().as_ref());
            }
            if self.ui.get_stats_open() {
                self.show_stats();
            }
        }
        if let Some(status) = status.filter(|_| self.joining.is_none()) {
            self.ui.set_voice_status(status.into());
        }
        let before: Vec<_> = self.speaking.iter().map(|s| s.0).collect();
        self.speaking.retain_mut(|(id, left)| {
            *left -= 1;
            *left > 0 && !loud.contains(id)
        });
        self.speaking
            .extend(loud.into_iter().map(|id| (id, SPEAKING_TICKS)));
        let mut after: Vec<_> = self.speaking.iter().map(|s| s.0).collect();
        let mut before = before;
        before.sort_unstable();
        after.sort_unstable();
        if before != after {
            self.show_side();
        }
        self.update_timer();
    }
}

fn connect_editor(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_editor_moved(move |x, y, width, height, visible| {
        if let Some(ui) = weak.upgrade() {
            let scale = ui.window().scale_factor();
            let area = [x, y, width, height].map(|v| (v * scale).round() as i32);
            editor::place(visible.then_some(area), scale);
        }
    });
    ui.on_load_rich(|text| editor::load(&text));
    ui.on_read_rich(|| editor::read().unwrap_or_default().into());
    ui.on_focus_rich(editor::focus);
    ui.on_unfocus_rich(editor::unfocus);
    ui.on_apply_format(|i| {
        use Action::*;
        let actions = [Bold, Italic, Strike, Heading, Bullets, Numbers];
        if let Some(action) = actions.get(i as usize) {
            editor::format(*action);
        }
    });
    let picker = SMILIES.iter().enumerate().map(|(i, (name, typed))| Smiley {
        character: smilies::character(i).to_string().into(),
        code: format!(":{name}:").into(),
        hint: format!(":{name}:  {typed}").trim_end().into(),
    });
    ui.set_smilies(ModelRc::new(picker.collect::<VecModel<_>>()));
    ui.on_insert_smiley(|i| editor::insert_smiley(i as usize));
    ui.on_insert_emoji(|text| editor::insert(&text));
    ui.on_copy_message(|text| clipboard::set_text(&text));
}

enum Scroll {
    /// Ans Ende, falls der Verlauf schon dort stand.
    Follow,
    End,
    /// Oben kamen ältere Nachrichten dazu. Vorher waren es so viele Zeilen.
    Keep(usize),
}

/// Übernimmt neue Zeilen, lässt gleiche am Anfang und am Ende aber unangetastet. So bleiben
/// etwa eine Textauswahl und die Position im Verlauf erhalten.
pub fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, new: Vec<T>) {
    let old = model.row_count();
    let same = |a: usize, b: usize| model.row_data(a).as_ref() == new.get(b);
    let shorter = old.min(new.len());
    let start = (0..shorter).take_while(|i| same(*i, *i)).count();
    let end = (0..shorter - start)
        .take_while(|i| same(old - 1 - i, new.len() - 1 - i))
        .count();
    let (old_end, new_end) = (old - end, new.len() - end);
    let common = old_end.min(new_end);
    for i in (common..old_end).rev() {
        model.remove(i);
    }
    for (i, row) in new.into_iter().enumerate().take(new_end).skip(start) {
        match i < common {
            true => model.set_row_data(i, row),
            false => model.insert(i, row),
        }
    }
}

/// Testfenster sollen dem Nutzer nicht den Fokus wegnehmen.
pub fn pretends_front() -> bool {
    cfg!(debug_assertions) && std::env::var_os("CRUMBLE_FRONT").is_some()
}

pub fn is_in_foreground() -> bool {
    if pretends_front() {
        return true;
    }
    let window = editor::window();
    let mut process = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process));
        // Das Menü des Symbols neben der Uhr gehört auch zur App, das Fenster ist dabei oft zu.
        process == std::process::id()
            && IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
    }
}

/// Lässt die Taskleiste kurz blinken. Danach bleibt der Knopf markiert, bis das Fenster vorn ist.
fn flash() {
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: editor::window(),
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        uCount: 3,
        dwTimeout: 0,
    };
    let _ = unsafe { FlashWindowEx(&info) };
}

fn local(sent: i64) -> DateTime<Local> {
    DateTime::from_timestamp_millis(sent)
        .unwrap_or_default()
        .with_timezone(&Local)
}

fn day_number(sent: i64) -> i32 {
    local(sent).num_days_from_ce()
}

fn day_name(sent: i64, today: DateTime<Local>) -> String {
    let day = local(sent);
    match today.num_days_from_ce() - day.num_days_from_ce() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => day.format("%A, %-d %B %Y").to_string(),
    }
}

fn shown(status: Option<Status>) -> Presence {
    match status {
        None => Presence::Offline,
        Some(Status::Online) => Presence::Online,
        Some(Status::Away) => Presence::Away,
        Some(Status::Busy) => Presence::Busy,
        Some(Status::Invisible) => Presence::Invisible,
    }
}

/// Was an einem neuen Benutzernamen nicht geht, sonst leer.
fn name_problem(name: &str) -> String {
    match forbidden_in_name(name) {
        Some(c) if c.is_control() || c.is_whitespace() => {
            "This name contains an invisible character. Please type it by hand".into()
        }
        Some(c) => format!("\"{c}\" is not allowed. Use letters, digits, spaces and _ - ."),
        None if name.trim().chars().count() > MAX_NAME => {
            format!("The name can have at most {MAX_NAME} characters")
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_reaches_every_target() {
        let lists: [&[i32]; 7] = [
            &[],
            &[1],
            &[1, 2, 3],
            &[0, 1, 2, 3],
            &[1, 3],
            &[1, 9, 3],
            &[4, 5, 1, 1, 3],
        ];
        for from in lists {
            for to in lists {
                let model = VecModel::from(from.to_vec());
                sync(&model, to.to_vec());
                assert_eq!(model.iter().collect::<Vec<_>>(), to, "{from:?}");
            }
        }
    }
}
