//! Nachrichten und Paketformat, von Client und Server genutzt.
//!
//! Pro Client gibt es eine QUIC-Verbindung. Der erste bidirektionale Stream trägt die
//! Steuernachrichten, jeder weitere eine Datei. Sprache läuft über Datagramme.

pub mod identity;
pub mod look;
pub mod net;
pub mod voice;

use look::Look;
use serde::{Deserialize, Serialize};

/// Wird beim TLS-Handshake verglichen. Bei jeder inkompatiblen Änderung erhöhen.
pub const ALPN: &[u8] = b"claudecord/11";

pub type PeerId = u16;
pub type ChannelId = u16;
/// Fortlaufend über alle Channels, eine höhere Nummer ist also immer neuer.
pub type MessageId = i64;
pub type FileId = i64;

/// Höchstlänge eines Namens in Zeichen.
pub const MAX_NAME: usize = 32;
/// Länge eines Passworts in Bytes.
pub const MIN_PASSWORD: usize = 8;
pub const MAX_PASSWORD: usize = 256;
/// Höchstlänge einer Nachricht in Bytes.
pub const MAX_TEXT: usize = 8000;
/// Höchstgröße einer Datei in Bytes und so viele hängen höchstens an einer Nachricht.
pub const MAX_FILE: u64 = 50 * 1024 * 1024;
pub const MAX_FILES: usize = 10;
/// Höchstlänge eines Dateinamens in Zeichen.
const MAX_FILE_NAME: usize = 100;

/// Codes, mit denen der Server eine Verbindung beendet. Der Grund steht als Text dabei. 0 heißt,
/// dass ein neuer Versuch sinnvoll ist.
pub mod closed {
    pub const REFUSED: u32 = 1;
    /// Das Gerät muss sich mit Name und Passwort anmelden.
    pub const SIGNED_OUT: u32 = 2;
    /// Das Konto gibt es, es ist aber noch nicht freigeschaltet.
    pub const PENDING: u32 = 3;
}

/// Das erste Zeichen, das in einem Benutzernamen nicht erlaubt ist. Streng, damit niemand mit
/// unsichtbaren Zeichen einen Namen nachahmt.
pub fn forbidden_in_name(name: &str) -> Option<char> {
    let mut chars = name.trim().chars();
    chars.find(|c| !c.is_alphanumeric() && !" _-.".contains(*c))
}

/// Entfernt Leerraum am Rand. `None`, wenn die Nachricht so nicht gesendet werden darf.
pub fn clean_text(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

/// Wie [`clean_text`], nur darf der Text neben Dateien auch fehlen.
pub fn clean_post(text: &str, has_files: bool) -> Option<&str> {
    match text.trim() {
        "" if has_files => Some(""),
        _ => clean_text(text),
    }
}

/// Macht aus einem fremden Dateinamen einen, der unter Windows gültig und nicht irreführend ist.
pub fn clean_file_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let is_bad = |c: char| {
        // Mit den letzten beiden Bereichen ließe sich eine Endung rückwärts schreiben.
        c.is_control()
            || "<>:\"|?*".contains(c)
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    let name: String = name.chars().filter(|c| !is_bad(*c)).collect();
    let name = name.trim().trim_end_matches(['.', ' ']);
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if name[dot..].chars().count() <= 12 => name.split_at(dot),
        _ => (name, ""),
    };
    let room = MAX_FILE_NAME - extension.chars().count();
    let mut stem: String = stem.chars().take(room).collect();
    // Namen von Geräten, die Windows nicht als Datei anlegt.
    let base = stem.split('.').next().unwrap_or_default().to_uppercase();
    let numbered = |s: &str| s.len() == 4 && (s.starts_with("COM") || s.starts_with("LPT"));
    if ["CON", "PRN", "AUX", "NUL"].contains(&base.trim()) || numbered(&base) {
        stem.insert(0, '_');
    }
    if stem.is_empty() {
        stem.push_str("file");
    }
    stem + extension
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ChannelKind {
    Text,
    Voice,
    /// Textchat zwischen zwei Personen. Für jede trägt er den Namen der anderen.
    Direct,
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
    pub files: Vec<File>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub id: FileId,
    pub name: String,
    pub size: u64,
    /// Nur, wenn die App es anzeigen kann.
    pub picture: Option<Picture>,
}

/// Maße in Pixeln.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

/// Größere bewegte Bilder bleiben stehen. Gepackt sind sie oft winzig, ausgepackt nicht.
pub const MAX_ANIMATED_PIXELS: u64 = 4_000_000;

impl Picture {
    pub fn can_move(&self) -> bool {
        self.animated && self.width as u64 * self.height as u64 <= MAX_ANIMATED_PIXELS
    }
}

/// Erste Nachricht jedes weiteren Streams.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FileRequest {
    /// Danach folgt der Inhalt. Die Antwort ist `Result<File, String>`.
    Upload { name: String, size: u64 },
    /// Die Antwort ist `Result<u64, String>` mit der Größe, danach folgt der Inhalt.
    Download {
        id: FileId,
        /// Kleine Fassung eines Bildes, falls es eine gibt.
        preview: bool,
    },
}

/// Stellt jede Person für sich selbst ein. Gespeichert ist die Nummer, Neues also nur anhängen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Status {
    #[default]
    Online,
    Away,
    /// Bitte nicht stören.
    Busy,
    /// Für die anderen nicht da, außer im Gespräch.
    Invisible,
}

impl Status {
    pub const ALL: [Self; 4] = [Self::Online, Self::Away, Self::Busy, Self::Invisible];
}

/// Was jemand an diesem Gerät abgeschaltet hat. Die anderen sehen es im Voice-Channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Silence {
    pub microphone: bool,
    pub output: bool,
}

/// Eine bestehende Verbindung.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub id: PeerId,
    pub name: String,
    pub voice: Option<ChannelId>,
    pub status: Status,
    pub silence: Silence,
}

impl Peer {
    /// Ob die anderen von dieser Verbindung wissen dürfen. Im Gespräch geht es nicht ohne.
    pub fn is_visible(&self) -> bool {
        self.status != Status::Invisible || self.voice.is_some()
    }

    pub fn is_visible_to(&self, name: &str) -> bool {
        self.is_visible() || self.name == name
    }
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
        /// Vorher hochgeladen.
        files: Vec<FileId>,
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
    /// Den Direktchat mit jemandem öffnen, die Antwort ist `Channel`.
    Direct {
        name: String,
    },
    /// Meldet zugleich alle anderen Geräte der Person ab.
    ChangePassword(PasswordChange),
    /// Den eigenen Status ändern.
    Status(Status),
    /// Mikrofon oder Ausgabe ab- oder angeschaltet. Gilt nur für diese Verbindung.
    Silence(Silence),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMessage {
    /// Erste Antwort. `peers` enthält auch den Empfänger selbst, aber keine Unsichtbaren.
    Welcome {
        id: PeerId,
        name: String,
        channels: Vec<Channel>,
        peers: Vec<Peer>,
        /// Kekse aller, die sich einen ausgesucht haben, auch wenn sie nicht da sind.
        looks: Vec<(String, Look)>,
        /// Alle, die den Server nutzen dürfen, auch der Empfänger selbst.
        people: Vec<String>,
    },
    /// Jemand ist neu da oder hat Voice-Channel oder Status gewechselt.
    Peer(Peer),
    /// Jemand ist weg oder jetzt unsichtbar.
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
    /// Jemand wurde freigeschaltet oder gelöscht.
    People(Vec<String>),
    /// Ein Direktchat, den es für den Empfänger noch nicht gab oder den er öffnen wollte.
    Channel(Channel),
    /// Antwort auf `ChangePassword`, mit dem Grund, falls es nicht ging.
    PasswordChanged(Option<String>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_harmless() {
        for (name, clean) in [
            ("Foto 1.jpg", "Foto 1.jpg"),
            ("..\\..\\a/b.txt", "b.txt"),
            ("a\u{202E}gpj.exe", "agpj.exe"),
            ("x:y?.txt. ", "xy.txt"),
            ("nul.txt", "_nul.txt"),
            ("..", "file"),
            ("", "file"),
        ] {
            assert_eq!(clean_file_name(name), clean);
        }
        let long = clean_file_name(&("ä".repeat(300) + ".tar"));
        assert!(long.chars().count() == MAX_FILE_NAME && long.ends_with(".tar"));
    }

    #[test]
    fn text_limits() {
        assert_eq!(clean_text("  a\nb \n"), Some("a\nb"));
        assert_eq!(clean_text(" \n"), None);
        assert!(clean_text(&"x".repeat(MAX_TEXT)).is_some());
        assert!(clean_text(&"x".repeat(MAX_TEXT + 1)).is_none());
    }
}
