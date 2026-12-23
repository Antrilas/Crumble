//! Zustand des Chats, unabhängig von der Oberfläche. Verarbeitet Meldungen des Servers und
//! Eingaben und liefert, was daraufhin zu senden ist.

use std::collections::{BTreeMap, HashMap};

use protocol::look::Look;
use protocol::{
    Channel, ChannelId, ChannelKind, ClientMessage, Message, MessageId, Peer, PeerId,
    ServerMessage, clean_text,
};

/// Kurz nacheinander geschriebene Nachrichten stehen ohne eigene Kopfzeile untereinander.
const GROUP_MS: i64 = 5 * 60 * 1000;

#[derive(Default)]
pub struct State {
    pub online: bool,
    pub me: PeerId,
    pub name: String,
    pub channels: Vec<ChannelState>,
    pub peers: BTreeMap<PeerId, Peer>,
    /// Selbst ausgesuchte Kekse, nach Namen.
    pub looks: HashMap<String, Look>,
    /// Der angezeigte Text-Channel, 0 vor der ersten Anmeldung.
    pub selected: ChannelId,
    /// Ob der Nutzer das Fenster gerade vor sich hat. Nur dann gilt Neues als gelesen.
    pub active: bool,
}

pub struct ChannelState {
    pub info: Channel,
    messages: BTreeMap<MessageId, Message>,
    /// Die neuesten Nachrichten sind da.
    pub loaded: bool,
    loading: bool,
    /// Es gibt ältere, die noch nicht geladen sind.
    pub more: bool,
    /// Gesendet, aber vom Server noch nicht bestätigt.
    pending: Vec<Pending>,
    /// Alles nach dieser Nachricht steht unter der Linie „Neu".
    divider: Option<MessageId>,
}

struct Pending {
    key: i64,
    text: String,
    sent: i64,
}

#[derive(Debug, PartialEq)]
pub enum Row<'a> {
    Day(i64),
    New,
    Message {
        message: &'a Message,
        /// Mit Name und Uhrzeit darüber.
        head: bool,
    },
    Pending {
        text: &'a str,
        sent: i64,
        head: bool,
    },
}

impl ChannelState {
    pub fn is_unread(&self) -> bool {
        self.info.latest > self.info.read
    }

    /// `day` ordnet einem Zeitpunkt den Kalendertag zu.
    pub fn rows<'a>(&'a self, me: &str, day: impl Fn(i64) -> i32) -> Vec<Row<'a>> {
        let mut rows = Vec::with_capacity(self.messages.len() + self.pending.len() + 8);
        let mut previous: Option<(&str, i64)> = None;
        let mut divider = self.divider;
        let mut start = |rows: &mut Vec<Row<'a>>, author: &'a str, sent, id| {
            let new_day = previous.is_none_or(|(_, before)| day(before) != day(sent));
            if new_day {
                rows.push(Row::Day(sent));
            }
            let is_new = divider.is_some_and(|d| id > d);
            if is_new {
                divider = None;
                rows.push(Row::New);
            }
            let same = previous.is_some_and(|(a, t)| a == author && sent - t < GROUP_MS);
            previous = Some((author, sent));
            new_day || is_new || !same
        };
        for message in self.messages.values() {
            let head = start(&mut rows, &message.author, message.sent, message.id);
            rows.push(Row::Message { message, head });
        }
        // Eigene unbestätigte Nachrichten stehen immer unten und sind nie „neu".
        let last = self.messages.values().next_back();
        let mut previous = last.map(|m| (m.author == me, m.sent));
        for p in &self.pending {
            let head = previous.is_none_or(|(mine, t)| !mine || p.sent - t >= GROUP_MS);
            previous = Some((true, p.sent));
            rows.push(Row::Pending {
                text: &p.text,
                sent: p.sent,
                head,
            });
        }
        rows
    }

    pub fn message(&self, id: MessageId) -> Option<&Message> {
        self.messages.get(&id)
    }

    fn request(&mut self, before: Option<MessageId>) -> ClientMessage {
        self.loading = true;
        ClientMessage::History {
            channel: self.info.id,
            before,
        }
    }
}

impl State {
    pub fn current(&self) -> Option<&ChannelState> {
        self.channels.iter().find(|c| c.info.id == self.selected)
    }

    fn channel(&mut self, id: ChannelId) -> Option<&mut ChannelState> {
        self.channels.iter_mut().find(|c| c.info.id == id)
    }

    /// Der eigene Voice-Channel.
    pub fn voice(&self) -> Option<ChannelId> {
        self.peers.get(&self.me)?.voice
    }

    /// Verbindung verloren. Der Verlauf bleibt lesbar.
    pub fn go_offline(&mut self) {
        self.online = false;
        self.peers.clear();
    }

    pub fn apply(&mut self, message: ServerMessage) -> Vec<ClientMessage> {
        match message {
            ServerMessage::Welcome {
                id,
                name,
                channels,
                peers,
                looks,
            } => {
                self.looks = looks.into_iter().collect();
                return self.welcome(id, name, channels, peers);
            }
            ServerMessage::Look { name, look } => {
                self.looks.insert(name, look);
            }
            ServerMessage::PasswordChanged(_) => {}
            ServerMessage::Peer(peer) => {
                self.peers.insert(peer.id, peer);
            }
            ServerMessage::Left { id } => {
                self.peers.remove(&id);
            }
            ServerMessage::History {
                channel,
                before,
                messages,
                more,
            } => {
                if let Some(c) = self.channel(channel) {
                    if before.is_none() {
                        // Der Server schickt alles in der Reihenfolge der Änderungen. Diese
                        // Antwort enthält also auch, was inzwischen gemeldet wurde.
                        c.messages.clear();
                        c.loaded = true;
                    }
                    c.messages.extend(messages.into_iter().map(|m| (m.id, m)));
                    c.more = more;
                    c.loading = false;
                }
            }
            ServerMessage::Posted { key, message } => return self.posted(key, message),
            ServerMessage::Edited(message) => {
                if let Some(c) = self.channel(message.channel)
                    && let Some(old) = c.messages.get_mut(&message.id)
                {
                    *old = message;
                }
            }
            ServerMessage::Deleted { channel, id } => {
                if let Some(c) = self.channel(channel) {
                    c.messages.remove(&id);
                }
            }
        }
        Vec::new()
    }

    fn welcome(
        &mut self,
        me: PeerId,
        name: String,
        channels: Vec<Channel>,
        peers: Vec<Peer>,
    ) -> Vec<ClientMessage> {
        self.online = true;
        self.me = me;
        self.name = name;
        self.peers = peers.into_iter().map(|p| (p.id, p)).collect();
        let mut old = std::mem::take(&mut self.channels);
        let mut requests = Vec::new();
        for info in channels {
            let channel = match old.iter().position(|c| c.info.id == info.id) {
                // Der alte Verlauf bleibt sichtbar, bis der neue da ist.
                Some(i) => ChannelState {
                    info,
                    loaded: false,
                    loading: false,
                    ..old.swap_remove(i)
                },
                None => ChannelState {
                    info,
                    messages: BTreeMap::new(),
                    loaded: false,
                    loading: false,
                    more: false,
                    pending: Vec::new(),
                    divider: None,
                },
            };
            // Was schon ankam, erkennt der Server am Schlüssel.
            requests.extend(channel.pending.iter().map(|p| ClientMessage::Post {
                channel: channel.info.id,
                key: p.key,
                text: p.text.clone(),
            }));
            self.channels.push(channel);
        }
        if self.current().is_none() {
            let first = |c: &&ChannelState| c.info.kind == ChannelKind::Text;
            self.selected = self.channels.iter().find(first).map_or(0, |c| c.info.id);
        }
        requests.extend(self.select(self.selected));
        requests
    }

    fn posted(&mut self, key: i64, message: Message) -> Vec<ClientMessage> {
        let (id, channel) = (message.id, message.channel);
        let mine = message.author == self.name;
        let watching = self.active && self.selected == channel;
        let Some(c) = self.channel(channel) else {
            return Vec::new();
        };
        if mine {
            c.pending.retain(|p| p.key != key);
            c.info.read = c.info.read.max(id);
            c.divider = None;
        } else if !watching && c.divider.is_none() {
            c.divider = Some(c.info.read);
        }
        c.info.latest = c.info.latest.max(id);
        // Ohne die Nachrichten davor entstünde eine Lücke.
        if c.loaded {
            c.messages.insert(id, message);
        }
        self.mark_read().into_iter().collect()
    }

    /// Zeigt einen Text-Channel an.
    pub fn select(&mut self, id: ChannelId) -> Vec<ClientMessage> {
        let (online, switched) = (self.online, self.selected != id);
        if switched && let Some(old) = self.channel(self.selected) {
            old.divider = None;
        }
        self.selected = id;
        let Some(c) = self.channel(id) else {
            return Vec::new();
        };
        if c.is_unread() && c.divider.is_none() {
            c.divider = Some(c.info.read);
        }
        let mut requests = Vec::new();
        if online && !c.loaded && !c.loading {
            requests.push(c.request(None));
        }
        requests.extend(self.mark_read());
        requests
    }

    pub fn set_active(&mut self, active: bool) -> Option<ClientMessage> {
        self.active = active;
        self.mark_read()
    }

    fn mark_read(&mut self) -> Option<ClientMessage> {
        if !self.active || !self.online {
            return None;
        }
        let c = self.channel(self.selected).filter(|c| c.is_unread())?;
        c.info.read = c.info.latest;
        Some(ClientMessage::Read {
            channel: c.info.id,
            up_to: c.info.latest,
        })
    }

    pub fn load_older(&mut self) -> Option<ClientMessage> {
        if !self.online {
            return None;
        }
        let c = self.channel(self.selected)?;
        if !c.loaded || c.loading || !c.more {
            return None;
        }
        let first = *c.messages.keys().next()?;
        Some(c.request(Some(first)))
    }

    /// Nimmt eine neue Nachricht an, auch ohne Verbindung. `None`, wenn sie leer oder zu lang
    /// ist.
    pub fn post(&mut self, text: &str, key: i64, now: i64) -> Option<ClientMessage> {
        let text = clean_text(text)?.to_owned();
        let c = self.channel(self.selected)?;
        c.pending.push(Pending {
            key,
            text: text.clone(),
            sent: now,
        });
        c.divider = None;
        Some(ClientMessage::Post {
            channel: c.info.id,
            key,
            text,
        })
    }

    /// Die neueste eigene Nachricht im angezeigten Channel.
    pub fn last_own(&self) -> Option<&Message> {
        let mut messages = self.current()?.messages.values();
        messages.rfind(|m| m.author == self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GENERAL: ChannelId = 1;
    const GAMES: ChannelId = 3;

    fn message(id: MessageId, author: &str, minute: i64) -> Message {
        Message {
            id,
            channel: GENERAL,
            author: author.into(),
            sent: minute * 60_000,
            edited: false,
            text: format!("Text {id}"),
        }
    }

    fn channel(id: ChannelId, kind: ChannelKind, latest: MessageId, read: MessageId) -> Channel {
        let name = format!("c{id}");
        Channel {
            id,
            kind,
            name,
            latest,
            read,
        }
    }

    fn welcome(latest: MessageId, read: MessageId) -> ServerMessage {
        ServerMessage::Welcome {
            id: 5,
            name: "Anna".into(),
            channels: vec![
                channel(GENERAL, ChannelKind::Text, latest, read),
                channel(2, ChannelKind::Voice, 0, 0),
                channel(GAMES, ChannelKind::Text, 0, 0),
            ],
            peers: vec![Peer {
                id: 5,
                name: "Anna".into(),
                voice: None,
            }],
            looks: Vec::new(),
        }
    }

    fn history(messages: Vec<Message>, before: Option<MessageId>, more: bool) -> ServerMessage {
        ServerMessage::History {
            channel: GENERAL,
            before,
            messages,
            more,
        }
    }

    fn ask(before: Option<MessageId>) -> ClientMessage {
        ClientMessage::History {
            channel: GENERAL,
            before,
        }
    }

    fn read(up_to: MessageId) -> ClientMessage {
        ClientMessage::Read {
            channel: GENERAL,
            up_to,
        }
    }

    /// Kurzform der Zeilen: T Tag, N Neu, Nummer mit * bei Kopfzeile, ? unbestätigt.
    fn rows(state: &State) -> String {
        let day = |sent: i64| (sent / 86_400_000) as i32;
        let rows = state.current().unwrap().rows(&state.name, day);
        let star = |head: bool| if head { "*" } else { "" };
        let text = rows.iter().map(|row| match row {
            Row::Day(_) => "T".into(),
            Row::New => "N".into(),
            Row::Message { message, head } => format!("{}{}", message.id, star(*head)),
            Row::Pending { head, .. } => format!("?{}", star(*head)),
        });
        text.collect::<Vec<_>>().join(" ")
    }

    fn started(latest: MessageId, read: MessageId) -> State {
        let mut state = State {
            active: true,
            ..State::default()
        };
        state.apply(welcome(latest, read));
        state
    }

    #[test]
    fn rows_are_grouped_and_divided() {
        let mut state = started(6, 3);
        let day = 24 * 60;
        let messages = vec![
            message(1, "Anna", 0),
            message(2, "Anna", 4),
            message(3, "Ben", 5),
            message(4, "Ben", 6),
            message(5, "Ben", 20),
            message(6, "Ben", day),
        ];
        state.apply(history(messages, None, false));
        assert_eq!(rows(&state), "T 1* 2 3* N 4* 5* T 6*");
    }

    #[test]
    fn opening_and_watching_marks_as_read() {
        let mut state = State {
            active: true,
            ..State::default()
        };
        assert_eq!(state.apply(welcome(4, 2)), [ask(None), read(4)]);
        state.apply(history(vec![message(4, "Ben", 0)], None, false));
        let posted = |id, minute| ServerMessage::Posted {
            key: 1,
            message: message(id, "Ben", minute),
        };
        assert_eq!(state.apply(posted(5, 1)), [read(5)]);
        // Fenster im Hintergrund: bleibt ungelesen und bekommt eine Linie.
        state.current_mut().divider = None;
        state.set_active(false);
        assert_eq!(state.apply(posted(6, 2)), []);
        assert!(state.current().unwrap().is_unread());
        assert_eq!(state.set_active(true), Some(read(6)));
        assert_eq!(rows(&state), "T 4* 5 N 6*");
        // Beim Wechseln verschwindet die Linie.
        state.select(GAMES);
        state.select(GENERAL);
        assert_eq!(rows(&state), "T 4* 5 6");
    }

    #[test]
    fn unsent_messages_survive_a_broken_connection() {
        let mut state = started(1, 1);
        state.apply(history(vec![message(1, "Anna", 0)], None, false));
        assert!(state.post("  ", 7, 0).is_none());
        let post = state.post(" Text 2 ", 7, 60_000).unwrap();
        assert_eq!(rows(&state), "T 1* ?");
        state.go_offline();
        assert_eq!(state.apply(welcome(1, 1)), [post, ask(None)]);
        state.apply(history(vec![message(1, "Anna", 0)], None, false));
        let confirmed = message(2, "Anna", 1);
        let posted = |key| ServerMessage::Posted {
            key,
            message: confirmed.clone(),
        };
        state.apply(posted(7));
        state.apply(posted(7));
        assert_eq!(rows(&state), "T 1* 2");
        assert!(!state.current().unwrap().is_unread());
    }

    #[test]
    fn older_messages_are_loaded_once() {
        let mut state = started(9, 9);
        assert_eq!(state.load_older(), None);
        state.apply(history(vec![message(9, "Ben", 9)], None, true));
        assert_eq!(state.load_older(), Some(ask(Some(9))));
        assert_eq!(state.load_older(), None);
        state.apply(history(vec![message(8, "Ben", 8)], Some(9), false));
        assert_eq!(state.load_older(), None);
        assert_eq!(rows(&state), "T 8* 9");
    }

    #[test]
    fn changes_apply_only_to_known_messages() {
        let mut state = started(2, 2);
        state.apply(history(
            vec![message(1, "Anna", 0), message(2, "Ben", 0)],
            None,
            false,
        ));
        for id in [1, 77] {
            state.apply(ServerMessage::Edited(Message {
                edited: true,
                ..message(id, "Anna", 0)
            }));
        }
        assert!(state.last_own().unwrap().edited);
        state.apply(ServerMessage::Deleted {
            channel: GENERAL,
            id: 1,
        });
        assert_eq!(rows(&state), "T 2*");
        assert!(state.last_own().is_none());
    }

    impl State {
        fn current_mut(&mut self) -> &mut ChannelState {
            self.channel(self.selected).unwrap()
        }
    }
}
