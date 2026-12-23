//! Verbindet Oberfläche, Zustand und Sitzung. Läuft komplett im Thread der Oberfläche.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use audio::device::Error;
use chrono::{DateTime, Datelike, Local};
use claudecord_client::link::{FailureKind, Server, SignedIn, sign_in};
use claudecord_client::session::{Event, Options, Session};
use claudecord_client::settings::Settings;
use claudecord_client::state::{Row, State};
use claudecord_client::stats::History;
use claudecord_client::update::{self, Update};
use claudecord_client::{AudioOptions, BadNetwork};
use protocol::look::Look;
use protocol::{ChannelKind, ClientMessage, Login, MAX_TEXT, MIN_PASSWORD, PeerId, ServerMessage};
use slint::{ComponentHandle, Image, Model, ModelRc, StyledText, Timer, TimerMode, VecModel};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::preferences::Preferences;
use crate::profile::Profile;
use crate::{ChatKind, ChatRow, MainWindow, SideKind, SideRow};

/// So oft werden Sprechanzeige und Fensterfokus geprüft, solange es nötig ist.
const TICK: Duration = Duration::from_millis(100);
/// So lange bleibt die Sprechanzeige nach dem letzten lauten Moment an, in Ticks.
const SPEAKING_TICKS: u8 = 3;
/// Ab diesem Spitzenpegel gilt jemand als sprechend, etwa -40 dBFS.
const SPEAKING_PEAK: f32 = 0.01;

pub struct App {
    pub ui: MainWindow,
    data: PathBuf,
    pub audio: AudioOptions,
    pub settings: Settings,
    pub preferences: Preferences,
    pub state: State,
    pub session: Option<Session>,
    signing_out: bool,
    /// Nach dem Beenden die neue Version starten.
    restart: bool,
    side: Rc<VecModel<SideRow>>,
    rows: Rc<VecModel<ChatRow>>,
    /// Bei wem der Lautstärkeregler offen ist.
    adjusting: String,
    /// Wer gerade spricht und wie viele Ticks das noch gilt.
    speaking: Vec<(PeerId, u8)>,
    timer: Timer,
    ticks: u32,
    pub history: History,
    pub profile: Profile,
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

pub fn run(data: PathBuf, mut audio: AudioOptions, server: Option<String>) -> Result<(), Error> {
    let settings = Settings::load(&data);
    (audio.input, audio.output) = (settings.input.clone(), settings.output.clone());
    let ui = MainWindow::new()?;
    let (side, rows) = (Rc::<VecModel<_>>::default(), Rc::<VecModel<_>>::default());
    ui.set_side(ModelRc::from(side.clone()));
    ui.set_rows(ModelRc::from(rows.clone()));

    let last = Server::last(&data).map(|s| s.host().to_owned());
    ui.set_server(server.or(last).unwrap_or_default().into());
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
    ui.on_leave(|| with_app(|app| app.with_session(|s| s.set_voice(None))));
    ui.on_toggle_mute(|| {
        with_app(|app| {
            app.settings.mic.muted = !app.settings.mic.muted;
            app.ui.set_muted(app.settings.mic.muted);
            app.mic_changed();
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
    crate::statistics::connect(&ui);
    let profile = crate::profile::connect(&ui);
    ui.on_retry(|| with_app(|app| app.with_session(Session::retry)));
    ui.on_load_older(|| {
        with_app(|app| {
            let request = app.state.load_older();
            app.send(request);
        })
    });
    ui.on_submit(|id, text| {
        let fits = text.trim().len() <= MAX_TEXT;
        with_app(move |app| match fits {
            true => app.submit(id as i64, &text),
            false => app.ui.set_notice("The message is too long.".into()),
        });
        fits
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
            if let Some(m) = app.state.last_own() {
                app.ui
                    .invoke_begin_edit(m.id as i32, m.text.as_str().into());
            }
        })
    });
    ui.on_delete(|id| {
        with_app(move |app| app.send([ClientMessage::Delete { id: id as i64 }]));
    });

    ui.set_version(update::VERSION.into());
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
        restart: false,
        side,
        rows,
        adjusting: String::new(),
        speaking: Vec::new(),
        timer: Timer::default(),
        ticks: 0,
        history: History::default(),
        profile,
        cookies: RefCell::default(),
    };
    app.connect();
    APP.set(Some(app));
    update::watch(|update| {
        let _ = slint::invoke_from_event_loop(move || with_app(|app| app.show_update(update)));
    });
    ui.run()?;
    if let Some(mut app) = APP.take() {
        app.stop_preview();
        if let Some(session) = app.session {
            session.close();
        }
        if app.restart {
            let args = std::env::args_os().skip(1);
            Command::new(std::env::current_exe()?).args(args).spawn()?;
        }
    }
    Ok(())
}

impl App {
    fn show_update(&self, update: Update) {
        let (text, ready) = match update {
            Update::Ready(version) => (format!("Crumble {version} is ready"), true),
            Update::Failed(version, reason) => {
                let reason = reason.trim_end_matches('.');
                (format!("Cannot install Crumble {version}: {reason}"), false)
            }
        };
        self.ui.set_update_text(text.into());
        self.ui.set_update_ready(ready);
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
        self.ui.set_profile_open(false);
        self.signing_out = false;
        Server::forget(&self.data);
        if let Some(session) = self.session.take() {
            // Wartet auf den Server, das soll das Fenster nicht aufhalten.
            std::thread::spawn(move || session.close());
        }
        self.state = State::default();
        self.speaking.clear();
        self.show(Scroll::Follow);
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
            Event::Message(message) => {
                let new_look = matches!(message, ServerMessage::Look { .. });
                scroll = match &message {
                    ServerMessage::History { before: None, .. } => Scroll::End,
                    ServerMessage::History { .. } => Scroll::Keep(self.rows.row_count()),
                    _ => Scroll::Follow,
                };
                self.state.active = is_in_foreground();
                let requests = self.state.apply(message);
                self.send(requests);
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
                if self.ui.get_password_busy() {
                    self.show_password_result("The connection was lost. Please try again", "");
                }
                self.ui.set_status(match failure.is_final() {
                    true => failure.reason.into(),
                    false => format!("{}. Trying again …", failure.reason).into(),
                });
            }
            Event::VoiceFailed(reason) => {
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
            if !text.is_empty() && old.is_some_and(|m| m.text != text) {
                let text = text.to_owned();
                self.send([ClientMessage::Edit { id: editing, text }]);
            }
            return;
        }
        let key = RandomState::new().build_hasher().finish() as i64;
        let now = Local::now().timestamp_millis();
        if let Some(post) = self.state.post(text, key, now) {
            // Ohne Verbindung sendet der Zustand sie nach der nächsten Anmeldung.
            if self.state.online {
                self.send([post]);
            }
            self.show(Scroll::End);
        }
    }

    pub fn show_follow(&mut self) {
        self.show(Scroll::Follow);
    }

    /// Bringt die Oberfläche auf den aktuellen Stand. Geändert werden nur betroffene Zeilen.
    fn show(&mut self, scroll: Scroll) {
        let (ui, state) = (&self.ui, &self.state);
        ui.set_online(state.online);
        ui.set_name(state.name.as_str().into());
        ui.set_cookie(self.cookie_of(&state.name));
        let voice = state
            .channels
            .iter()
            .find(|c| Some(c.info.id) == state.voice());
        ui.set_voice_channel(voice.map_or("", |c| &c.info.name).into());
        self.show_side();
        self.show_preview();

        let (ui, state) = (&self.ui, &self.state);
        let (at_end, at_start) = (ui.get_at_end(), ui.get_at_start());
        let current = state.current();
        ui.set_channel(current.map_or("", |c| &c.info.name).into());
        ui.set_loaded(current.is_some_and(|c| c.loaded));
        let today = Local::now();
        let rows = current.map_or(Vec::new(), |c| c.rows(&state.name, day_number));
        let rows = rows.iter().map(|row| self.chat_row(row, today)).collect();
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
                        false => Some(id) == state.voice(),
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
        side.push(SideRow {
            kind: SideKind::Premium,
            ..Default::default()
        });
        sync(&self.side, side);
        self.ui.set_speaking(self.is_speaking(state.me));
    }

    fn is_speaking(&self, id: PeerId) -> bool {
        self.speaking.iter().any(|(other, _)| *other == id)
    }

    fn chat_row(&self, row: &Row, today: DateTime<Local>) -> ChatRow {
        let (author, text, sent, head) = match row {
            Row::Day(sent) => {
                return ChatRow {
                    kind: ChatKind::Day,
                    time: day_name(*sent, today).into(),
                    ..Default::default()
                };
            }
            Row::New => {
                return ChatRow {
                    kind: ChatKind::New,
                    ..Default::default()
                };
            }
            Row::Message { message: m, head } => (&m.author[..], &m.text[..], m.sent, *head),
            Row::Pending { text, sent, head } => (&self.state.name[..], *text, *sent, *head),
        };
        let message = match row {
            Row::Message { message, .. } => Some(message),
            _ => None,
        };
        ChatRow {
            kind: message.map_or(ChatKind::Pending, |_| ChatKind::Message),
            id: message.map_or(0, |m| m.id as i32),
            author: author.into(),
            cookie: self.cookie_of(author),
            time: local(sent).format("%H:%M").to_string().into(),
            text: StyledText::from_plain_text(text),
            plain: text.into(),
            edited: message.is_some_and(|m| m.edited),
            own: author == self.state.name,
            head,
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
        if let Some(status) = status {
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

fn is_in_foreground() -> bool {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process)) };
    process == std::process::id()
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
