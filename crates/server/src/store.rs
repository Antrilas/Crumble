//! Channels, Nachrichten und Lesestände in SQLite.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use protocol::look::Look;
use protocol::net::Error;
use protocol::{
    Channel, ChannelId, ChannelKind, File, FileId, Message, MessageId, Picture, Status,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::access::{check_name, same};
use crate::disk::{self, Space};

/// So viele Nachrichten liefert eine Abfrage höchstens, und so viele Bytes Text ungefähr.
/// Damit bleibt jede Antwort unter der Höchstgröße des Protokolls.
const PAGE: usize = 50;
const PAGE_BYTES: usize = 40_000;

const SCHEMA: &str = "
CREATE TABLE channels (
    id   INTEGER PRIMARY KEY,
    kind INTEGER NOT NULL,              -- 0 Text, 1 Voice, 2 Direktchat
    name TEXT NOT NULL UNIQUE           -- Bei Direktchats beide Personen, siehe `pair`
) STRICT;
CREATE TABLE messages (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    channel INTEGER NOT NULL REFERENCES channels(id),
    author  TEXT NOT NULL,
    key     INTEGER NOT NULL,
    sent    INTEGER NOT NULL,           -- Millisekunden seit 1970
    edited  INTEGER NOT NULL DEFAULT 0,
    text    TEXT NOT NULL
) STRICT;
CREATE INDEX messages_by_channel ON messages(channel, id);
CREATE UNIQUE INDEX messages_by_key ON messages(author, key);
CREATE TABLE reads (
    person  TEXT NOT NULL,
    channel INTEGER NOT NULL REFERENCES channels(id),
    up_to   INTEGER NOT NULL,
    PRIMARY KEY (person, channel)
) STRICT, WITHOUT ROWID;
INSERT INTO channels (kind, name) VALUES (0, 'general'), (1, 'The Well'), (1, 'The Spring'), (1, 'The Source');
PRAGMA user_version = 1;
";

/// Version 2. Der Keks einer Person als JSON.
const LOOKS: &str = "
CREATE TABLE looks (
    person TEXT PRIMARY KEY,
    look   TEXT NOT NULL
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 2;
";

/// Version 3 kennt Direktchats. Ältere Server würden sie allen zeigen und dürfen die Datei darum
/// nicht mehr öffnen.
const DIRECT: &str = "PRAGMA user_version = 3;";

/// Trennt die Personen eines Direktchats. In Namen sind Steuerzeichen verboten, also ist das Paar
/// eindeutig und nie der Name eines Channels.
const SEPARATOR: char = '\n';

const MESSAGE: &str = "SELECT id, channel, author, sent, edited, text FROM messages";

/// Version 4 kennt Dateien. Der Inhalt liegt im Ordner `dateien` unter der Nummer.
const FILES: &str = "
CREATE TABLE files (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    message  INTEGER REFERENCES messages(id),   -- Fehlt, bis die Nachricht gesendet ist
    position INTEGER NOT NULL DEFAULT 0,        -- Reihenfolge in der Nachricht
    owner    TEXT NOT NULL,
    added    INTEGER NOT NULL,                  -- Millisekunden seit 1970
    name     TEXT NOT NULL,
    size     INTEGER NOT NULL,
    width    INTEGER,                           -- Nur bei Bildern
    height   INTEGER,
    animated INTEGER NOT NULL
) STRICT;
CREATE INDEX files_by_message ON files(message);
PRAGMA user_version = 4;
";

/// Version 5. Der Status einer Person als Nummer aus [`Status::ALL`].
const STATUSES: &str = "
CREATE TABLE statuses (
    person TEXT PRIMARY KEY,
    status INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 5;
";

/// So viel Platz dürfen alle Dateien zusammen belegen.
pub const MAX_STORAGE: u64 = 30_000_000_000;
pub const NO_SPACE: &str = "There is not enough storage left on the server to upload files";
/// So lange bleibt eine hochgeladene Datei liegen, deren Nachricht nie kam.
const UNUSED_MS: i64 = 24 * 60 * 60 * 1000;

pub struct Store {
    db: Connection,
    files: PathBuf,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, Error> {
        let files = dir.join("dateien");
        fs::create_dir_all(&files)?;
        let mut db = Connection::open(dir.join("chat.db"))?;
        // Die Verwaltung öffnet die Datei auch, während der Server läuft.
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        // Gelöschte Nachrichten auch in der Datei überschreiben.
        db.pragma_update(None, "secure_delete", true)?;
        let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let steps = [SCHEMA, LOOKS, DIRECT, FILES, STATUSES];
        let version =
            transaction.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?;
        let missing = steps.get(version as usize..);
        for step in missing.ok_or("The database is from a newer version")? {
            transaction.execute_batch(step)?;
        }
        transaction.commit()?;
        Ok(Self { db, files })
    }

    pub fn add_channel(&self, kind: ChannelKind, name: &str) -> Result<(), Error> {
        let name = check_name(name)?;
        let added = self.db.execute(
            "INSERT OR IGNORE INTO channels (kind, name) VALUES (?, ?)",
            params![kind as u8, name],
        )?;
        if added == 0 {
            return Err(format!("The channel \"{name}\" already exists").into());
        }
        Ok(())
    }

    pub fn rename_channel(&self, old: &str, new: &str) -> Result<(), Error> {
        let new = check_name(new)?;
        let changed = self.db.execute(
            "UPDATE OR IGNORE channels SET name = ? WHERE name = ? AND kind != 2",
            [new, old.trim()],
        )?;
        if changed == 0 {
            return Err("The old name does not exist or the new one is taken".into());
        }
        Ok(())
    }

    /// Alle Channels und die eigenen Direktchats mit dem Lesestand einer Person.
    pub fn channels(&self, person: &str) -> Result<Vec<Channel>, Error> {
        let mut query = self.db.prepare_cached(
            "SELECT id, kind, name,
                    (SELECT ifnull(max(m.id), 0) FROM messages m WHERE m.channel = c.id),
                    (SELECT ifnull(max(r.up_to), 0) FROM reads r
                     WHERE r.channel = c.id AND r.person = ?)
             FROM channels c ORDER BY id",
        )?;
        let channels = query.query_map([person], |r| {
            Ok(Channel {
                id: r.get(0)?,
                kind: kind(r.get(1)?),
                name: r.get(2)?,
                latest: r.get(3)?,
                read: r.get(4)?,
            })
        })?;
        let mut channels = channels.collect::<Result<Vec<_>, _>>()?;
        channels.retain_mut(|c| {
            if c.kind != ChannelKind::Direct {
                return true;
            }
            let Some(other) = other(&c.name, person).map(str::to_owned) else {
                return false;
            };
            c.name = other;
            true
        });
        Ok(channels)
    }

    /// Der Direktchat zweier Personen aus Sicht der ersten, und ob er neu ist.
    pub fn direct(&self, person: &str, other: &str) -> Result<(Channel, bool), Error> {
        let added = self.db.execute(
            "INSERT OR IGNORE INTO channels (kind, name) VALUES (2, ?)",
            [pair(person, other)],
        )?;
        let mut channels = self.channels(person)?.into_iter();
        let channel = channels.find(|c| c.kind == ChannelKind::Direct && c.name == other);
        Ok((channel.ok_or("The chat could not be created")?, added > 0))
    }

    /// Wer einen Channel sehen darf. `None`, wenn es ihn nicht gibt.
    pub fn audience(&self, id: ChannelId) -> Result<Option<(ChannelKind, Audience)>, Error> {
        let mut query = self
            .db
            .prepare_cached("SELECT kind, name FROM channels WHERE id = ?")?;
        let found = query.query_row([id], |r| Ok((kind(r.get(0)?), r.get::<_, String>(1)?)));
        Ok(found.optional()?.map(|(kind, name)| match kind {
            ChannelKind::Direct => (kind, Audience::Pair(name)),
            _ => (kind, Audience::Everyone),
        }))
    }

    /// Wie sich jemand bisher geschrieben hat, der hier schon war. An der genauen Schreibweise
    /// hängen Nachrichten und Direktchats.
    pub fn former_name(&self, name: &str) -> Result<Option<String>, Error> {
        for query in [
            "SELECT author FROM messages GROUP BY author ORDER BY max(id) DESC",
            "SELECT person FROM looks UNION SELECT person FROM reads",
        ] {
            let mut query = self.db.prepare_cached(query)?;
            let names = query.query_map([], |r| r.get(0))?;
            let names = names.collect::<Result<Vec<String>, _>>()?;
            if let Some(found) = names.into_iter().find(|n| same(n, name)) {
                return Ok(Some(found));
            }
        }
        let mut query = self
            .db
            .prepare_cached("SELECT name FROM channels WHERE kind = 2")?;
        let pairs = query.query_map([], |r| r.get(0))?;
        let pairs = pairs.collect::<Result<Vec<String>, _>>()?;
        let mut names = pairs.iter().flat_map(|pair| pair.split(SEPARATOR));
        Ok(names.find(|n| same(n, name)).map(str::to_owned))
    }

    pub fn looks(&self) -> Result<Vec<(String, Look)>, Error> {
        let mut query = self.db.prepare_cached("SELECT person, look FROM looks")?;
        let looks = query.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let looks = looks.map(|row| {
            let (person, look) = row?;
            Ok((person, serde_json::from_str(&look)?))
        });
        looks.collect()
    }

    pub fn set_look(&self, person: &str, look: &Look) -> Result<(), Error> {
        self.db.execute(
            "INSERT OR REPLACE INTO looks (person, look) VALUES (?, ?)",
            [person, &serde_json::to_string(look)?],
        )?;
        Ok(())
    }

    pub fn status(&self, person: &str) -> Result<Status, Error> {
        let mut query = self
            .db
            .prepare_cached("SELECT status FROM statuses WHERE person = ?")?;
        let number = query.query_row([person], |r| r.get::<_, u8>(0));
        let status = number
            .optional()?
            .and_then(|n| Status::ALL.get(n as usize).copied());
        Ok(status.unwrap_or_default())
    }

    pub fn set_status(&self, person: &str, status: Status) -> Result<(), Error> {
        self.db.execute(
            "INSERT OR REPLACE INTO statuses (person, status) VALUES (?, ?)",
            params![person, status as u8],
        )?;
        Ok(())
    }

    /// Die neuesten Nachrichten vor `before`, älteste zuerst, und ob es noch ältere gibt.
    pub fn history(
        &self,
        channel: ChannelId,
        before: Option<MessageId>,
    ) -> Result<(Vec<Message>, bool), Error> {
        let mut query = self.db.prepare_cached(&format!(
            "{MESSAGE} WHERE channel = ? AND id < ? ORDER BY id DESC LIMIT ?"
        ))?;
        let before = before.unwrap_or(MessageId::MAX);
        let mut rows = query.query(params![channel, before, PAGE as i64 + 1])?;
        let (mut messages, mut bytes, mut more) = (Vec::new(), 0, false);
        while let Some(row) = rows.next()? {
            if messages.len() == PAGE || bytes > PAGE_BYTES {
                more = true;
                break;
            }
            let mut message = read(row)?;
            message.files = self.files_of(message.id)?;
            bytes += message.text.len();
            bytes += message
                .files
                .iter()
                .map(|f| f.name.len() + 40)
                .sum::<usize>();
            messages.push(message);
        }
        messages.reverse();
        Ok((messages, more))
    }

    /// Speichert eine Nachricht. `None`, wenn sie unter diesem Schlüssel schon ankam.
    /// Der Absender hat damit auch alles bis zu ihr gelesen.
    pub fn post(
        &mut self,
        channel: ChannelId,
        author: &str,
        key: i64,
        text: &str,
        files: &[FileId],
    ) -> Result<Option<Message>, Error> {
        let sent = now()?;
        let transaction = self.db.transaction()?;
        let added = transaction
            .prepare_cached(
                "INSERT INTO messages (channel, author, key, sent, text) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (author, key) DO NOTHING",
            )?
            .execute(params![channel, author, key, sent, text])?;
        if added == 0 {
            return Ok(None);
        }
        let id = transaction.last_insert_rowid();
        for (position, file) in files.iter().enumerate() {
            // Nur eigene, und jede nur einmal.
            transaction
                .prepare_cached(
                    "UPDATE files SET message = ?, position = ?
                     WHERE id = ? AND owner = ? AND message IS NULL",
                )?
                .execute(params![id, position as i64, file, author])?;
        }
        mark_read(&transaction, author, channel, id)?;
        transaction.commit()?;
        Ok(Some(Message {
            id,
            channel,
            author: author.to_owned(),
            sent,
            edited: false,
            text: text.to_owned(),
            files: self.files_of(id)?,
        }))
    }

    pub fn find(&self, author: &str, key: i64) -> Result<Option<Message>, Error> {
        let mut query = self
            .db
            .prepare_cached(&format!("{MESSAGE} WHERE author = ? AND key = ?"))?;
        let message = query.query_row(params![author, key], read).optional()?;
        self.with_files(message)
    }

    /// `None`, wenn es die Nachricht nicht (mehr) gibt oder sie jemand anderem gehört.
    pub fn edit(&self, id: MessageId, author: &str, text: &str) -> Result<Option<Message>, Error> {
        let mut query = self.db.prepare_cached(
            "UPDATE messages SET text = ?, edited = 1 WHERE id = ? AND author = ?
             RETURNING id, channel, author, sent, edited, text",
        )?;
        let message = query.query_row(params![text, id, author], read);
        self.with_files(message.optional()?)
    }

    /// Liefert den Channel der gelöschten Nachricht, sonst `None` wie bei `edit`.
    /// Die Dateien verschwinden mit.
    pub fn delete(&mut self, id: MessageId, author: &str) -> Result<Option<ChannelId>, Error> {
        let files = self.files_of(id)?;
        let transaction = self.db.transaction()?;
        let find = "SELECT channel FROM messages WHERE id = ? AND author = ?";
        let found = transaction.query_row(find, params![id, author], |r| r.get(0));
        let Some(channel) = found.optional()? else {
            return Ok(None);
        };
        transaction.execute("DELETE FROM files WHERE message = ?", [id])?;
        transaction.execute("DELETE FROM messages WHERE id = ?", [id])?;
        transaction.commit()?;
        for file in files {
            self.erase(file.id);
        }
        Ok(Some(channel))
    }

    fn with_files(&self, message: Option<Message>) -> Result<Option<Message>, Error> {
        let Some(mut message) = message else {
            return Ok(None);
        };
        message.files = self.files_of(message.id)?;
        Ok(Some(message))
    }

    fn files_of(&self, message: MessageId) -> Result<Vec<File>, Error> {
        let mut query = self.db.prepare_cached(
            "SELECT id, name, size, width, height, animated FROM files
             WHERE message = ? ORDER BY position",
        )?;
        let files = query.query_map([message], |r| {
            let (width, height): (Option<u32>, Option<u32>) = (r.get(3)?, r.get(4)?);
            let animated = r.get(5)?;
            Ok(File {
                id: r.get(0)?,
                name: r.get(1)?,
                size: r.get::<_, i64>(2)? as u64,
                picture: width.zip(height).map(|(width, height)| Picture {
                    width,
                    height,
                    animated,
                }),
            })
        })?;
        Ok(files.collect::<Result<_, _>>()?)
    }

    pub fn has_files(&self, message: MessageId) -> Result<bool, Error> {
        Ok(!self.files_of(message)?.is_empty())
    }

    fn path(&self, id: FileId) -> PathBuf {
        self.files.join(id.to_string())
    }

    fn preview_path(&self, id: FileId) -> PathBuf {
        self.files.join(format!("{id}-klein"))
    }

    pub fn temporary_file(&self, number: u64) -> PathBuf {
        self.files.join(format!("neu-{number}"))
    }

    fn erase(&self, id: FileId) {
        let _ = fs::remove_file(self.path(id));
        let _ = fs::remove_file(self.preview_path(id));
    }

    /// Löscht, was nie gesendet wurde. Fehler, wenn eine weitere Datei nicht mehr passt.
    pub fn make_room(&self, size: u64) -> Result<(), Error> {
        let mut query = self
            .db
            .prepare_cached("DELETE FROM files WHERE message IS NULL AND added < ? RETURNING id")?;
        let unused = query.query_map([now()? - UNUSED_MS], |r| r.get(0))?;
        for id in unused.collect::<Result<Vec<_>, _>>()? {
            self.erase(id);
        }
        if self.files_size()? + size > MAX_STORAGE {
            return Err(NO_SPACE.into());
        }
        Ok(())
    }

    /// Was alle Dateien zusammen belegen.
    pub fn files_size(&self) -> Result<u64, Error> {
        let sum = "SELECT ifnull(sum(size), 0) FROM files";
        Ok(self.db.query_row(sum, [], |r| r.get::<_, i64>(0))? as u64)
    }

    /// Platz auf dem Laufwerk, auf dem die Dateien liegen.
    pub fn space(&self) -> Result<Space, Error> {
        disk::space(&self.files)
    }

    /// Räumt nach einem Absturz auf. Nur beim Start des Servers, sonst träfe es laufende Uploads.
    pub fn remove_leftovers(&self) -> Result<(), Error> {
        let mut query = self.db.prepare("SELECT id FROM files")?;
        let known = query.query_map([], |r| r.get(0))?;
        let known: HashSet<FileId> = known.collect::<Result<_, _>>()?;
        for entry in fs::read_dir(&self.files)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix("-klein").unwrap_or(&name).parse();
            if !id.is_ok_and(|id| known.contains(&id)) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Übernimmt eine fertig empfangene Datei und vergibt ihre Nummer.
    pub fn add_file(
        &mut self,
        owner: &str,
        mut file: File,
        content: &Path,
        preview: Option<&[u8]>,
    ) -> Result<File, Error> {
        let (path, picture) = (self.files.clone(), file.picture);
        let transaction = self.db.transaction()?;
        transaction.execute(
            "INSERT INTO files (owner, added, name, size, width, height, animated)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                owner,
                now()?,
                file.name,
                file.size as i64,
                picture.map(|p| p.width),
                picture.map(|p| p.height),
                picture.is_some_and(|p| p.animated),
            ],
        )?;
        file.id = transaction.last_insert_rowid();
        if let Some(preview) = preview {
            fs::write(path.join(format!("{}-klein", file.id)), preview)?;
        }
        fs::rename(content, path.join(file.id.to_string()))?;
        transaction.commit()?;
        Ok(file)
    }

    /// Wo eine Datei liegt. `None`, wenn es sie nicht gibt oder die Person sie nicht sehen darf.
    pub fn file_for(
        &self,
        person: &str,
        id: FileId,
        preview: bool,
    ) -> Result<Option<PathBuf>, Error> {
        let mut query = self.db.prepare_cached(
            "SELECT f.owner, m.channel FROM files f LEFT JOIN messages m ON m.id = f.message
             WHERE f.id = ?",
        )?;
        let found = query.query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)));
        let allowed = match found.optional()? {
            None => false,
            Some((owner, None)) => owner == person,
            Some((_, Some(channel))) => {
                let audience = self.audience(channel)?;
                audience.is_some_and(|(_, a)| a.includes(person))
            }
        };
        let small = self.preview_path(id);
        Ok(allowed.then(|| match preview && small.exists() {
            true => small,
            false => self.path(id),
        }))
    }

    pub fn read(&self, person: &str, channel: ChannelId, up_to: MessageId) -> Result<(), Error> {
        Ok(mark_read(&self.db, person, channel, up_to)?)
    }
}

/// Millisekunden seit 1970.
fn now() -> Result<i64, Error> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    Ok(now.as_millis() as i64)
}

/// Wer die Nachrichten eines Channels sehen darf.
#[derive(Debug, PartialEq)]
pub enum Audience {
    Everyone,
    /// Das Paar, wie es in der Datenbank steht.
    Pair(String),
}

impl Audience {
    pub fn includes(&self, person: &str) -> bool {
        match self {
            Self::Everyone => true,
            Self::Pair(pair) => other(pair, person).is_some(),
        }
    }
}

fn pair(a: &str, b: &str) -> String {
    format!("{}{SEPARATOR}{}", a.min(b), a.max(b))
}

/// Die andere Person eines Direktchats. `None`, wenn `person` nicht dazugehört.
fn other<'a>(pair: &'a str, person: &str) -> Option<&'a str> {
    match pair.split_once(SEPARATOR)? {
        (a, b) if a == person => Some(b),
        (a, b) if b == person => Some(a),
        _ => None,
    }
}

fn kind(number: u8) -> ChannelKind {
    match number {
        0 => ChannelKind::Text,
        1 => ChannelKind::Voice,
        _ => ChannelKind::Direct,
    }
}

fn mark_read(
    db: &Connection,
    person: &str,
    channel: ChannelId,
    up_to: MessageId,
) -> rusqlite::Result<()> {
    db.prepare_cached(
        "INSERT INTO reads (person, channel, up_to) VALUES (?, ?, ?)
         ON CONFLICT DO UPDATE SET up_to = max(up_to, excluded.up_to)",
    )?
    .execute(params![person, channel, up_to])?;
    Ok(())
}

fn read(row: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(0)?,
        channel: row.get(1)?,
        author: row.get(2)?,
        sent: row.get(3)?,
        edited: row.get(4)?,
        text: row.get(5)?,
        // Kommen aus einer eigenen Tabelle.
        files: Vec::new(),
    })
}
