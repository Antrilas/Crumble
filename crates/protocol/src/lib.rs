//! Nachrichten und Paketformat, von Client und Server genutzt.
//!
//! Pro Client gibt es eine QUIC-Verbindung. Der erste bidirektionale Stream trägt die
//! Steuernachrichten, Sprache läuft über Datagramme.

pub mod identity;
pub mod look;
pub mod net;
pub mod voice;

use look::Look;
use serde::{Deserialize, Serialize};

/// Wird beim TLS-Handshake verglichen. Bei jeder inkompatiblen Änderung erhöhen.
pub const ALPN: &[u8] = b"claudecord/8";

pub type PeerId = u16;
pub type ChannelId = u16;
/// Fortlaufend über alle Channels, eine höhere Nummer ist also immer neuer.
pub type MessageId = i64;

/// Höchstlänge eines Namens in Zeichen.
pub const MAX_NAME: usize = 32;
/// Länge eines Passworts in Bytes.
pub const MIN_PASSWORD: usize = 8;
pub const MAX_PASSWORD: usize = 256;
/// Höchstlänge einer Nachricht in Bytes.
pub const MAX_TEXT: usize = 8000;

/// Codes, mit denen der Server eine Verbindung beendet. Der Grund steht als Text dabei. 0 heißt,
/// dass ein neuer Versuch sinnvoll ist.
pub mod closed {
    pub const REFUSED: u32 = 1;
    /// Das Gerät muss sich mit Name und Passwort anmelden.
    pub const SIGNED_OUT: u32 = 2;
    /// Das Konto gibt es, es ist aber noch nicht freigeschaltet.
    pub const PENDING: u32 = 3;
}

/// Entfernt Leerraum am Rand. `None`, wenn die Nachricht so nicht gesendet werden darf.
pub fn clean_text(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ChannelKind {
    Text,
    Voice,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub kind: ChannelKind,
    pub name: String,
    /// Neueste Nachricht, 0 in einem leeren Channel.
    pub latest: MessageId,
    /// Bis hierhin hat die angemeldete Person gelesen.
    pub read: MessageId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub channel: ChannelId,
    pub author: String,
    /// Millisekunden seit 1970, UTC.
    pub sent: i64,
    pub edited: bool,
    pub text: String,
}

/// Eine bestehende Verbindung.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub id: PeerId,
    pub name: String,
    pub voice: Option<ChannelId>,
}

/// Messwerte eines Clients im Gespräch. Zähler laufen seit dem Beitritt.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Aussetzer der eigenen Audioausgabe.
    pub glitches: u32,
    pub speakers: Vec<SpeakerReport>,
}

/// Wie ein Client einen anderen empfängt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeakerReport {
    pub id: PeerId,
    /// Vom Mikrofon des anderen bis zum eigenen Ohr.
    pub latency_ms: u16,
    pub buffer_ms: u16,
    pub lost: u32,
    pub sent: u32,
    /// Überbrückte Lücken.
    pub concealed: u32,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Login {
    pub name: String,
    pub password: String,
    /// Ein neues Konto anlegen.
    pub register: bool,
}

/// Ohne Passwort, damit es nie in einer Ausgabe landet.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { name, register, .. } = self;
        write!(f, "Login({name}, register: {register})")
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct PasswordChange {
    pub old: String,
    pub new: String,
}

impl std::fmt::Debug for PasswordChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PasswordChange")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMessage {
    /// Erste Nachricht jeder Verbindung.
    Hello {
        /// Nötig, solange der Server das Gerät noch nicht kennt.
        login: Option<Login>,
    },
    /// Voice-Channel betreten, wechseln oder verlassen.
    Voice {
        channel: Option<ChannelId>,
    },
    /// Ältere Nachrichten vor `before` oder die neuesten.
    History {
        channel: ChannelId,
        before: Option<MessageId>,
    },
    Post {
        channel: ChannelId,
        /// Zufällig. Nach einem Netzabbruch darf dieselbe Nachricht damit erneut gesendet
        /// werden, ohne doppelt zu erscheinen.
        key: i64,
        text: String,
    },
    /// Nur eigene Nachrichten.
    Edit {
        id: MessageId,
        text: String,
    },
    Delete {
        id: MessageId,
    },
    Read {
        channel: ChannelId,
        up_to: MessageId,
    },
    /// Dieses Gerät abmelden. Der Server beendet danach die Verbindung.
    SignOut,
    /// Im Gespräch alle paar Sekunden, für die Statusseite.
    Report(Report),
    /// Den eigenen Keks ändern.
    Look(Look),
    /// Meldet zugleich alle anderen Geräte der Person ab.
    ChangePassword(PasswordChange),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMessage {
    /// Erste Antwort. `peers` enthält auch den Empfänger selbst.
    Welcome {
        id: PeerId,
        name: String,
        channels: Vec<Channel>,
        peers: Vec<Peer>,
        /// Kekse aller, die sich einen ausgesucht haben, auch wenn sie nicht da sind.
        looks: Vec<(String, Look)>,
    },
    /// Jemand ist neu da oder hat den Voice-Channel gewechselt.
    Peer(Peer),
    Left {
        id: PeerId,
    },
    /// Antwort auf `History`, älteste zuerst.
    History {
        channel: ChannelId,
        before: Option<MessageId>,
        messages: Vec<Message>,
        /// Es gibt noch ältere.
        more: bool,
    },
    /// Geht an alle, auch an den Absender. Nur er kennt `key`.
    Posted {
        key: i64,
        message: Message,
    },
    Edited(Message),
    Deleted {
        channel: ChannelId,
        id: MessageId,
    },
    Look {
        name: String,
        look: Look,
    },
    /// Antwort auf `ChangePassword`, mit dem Grund, falls es nicht ging.
    PasswordChanged(Option<String>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_limits() {
        assert_eq!(clean_text("  a\nb \n"), Some("a\nb"));
        assert_eq!(clean_text(" \n"), None);
        assert!(clean_text(&"x".repeat(MAX_TEXT)).is_some());
        assert!(clean_text(&"x".repeat(MAX_TEXT + 1)).is_none());
    }
}
