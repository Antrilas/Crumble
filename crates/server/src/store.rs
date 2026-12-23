//! Channels, Nachrichten und Lesestände in SQLite.

use std::path::Path;
use std::time::{Duration, SystemTime};

use protocol::look::Look;
use protocol::net::Error;
use protocol::{Channel, ChannelId, ChannelKind, Message, MessageId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::access::check_name;

/// So viele Nachrichten liefert eine Abfrage höchstens, und so viele Bytes Text ungefähr.
/// Damit bleibt jede Antwort unter der Höchstgröße des Protokolls.
const PAGE: usize = 50;
const PAGE_BYTES: usize = 40_000;

const SCHEMA: &str = "
CREATE TABLE channels (
    id   INTEGER PRIMARY KEY,
    kind INTEGER NOT NULL,              -- 0 Text, 1 Voice
    name TEXT NOT NULL UNIQUE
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

const MESSAGE: &str = "SELECT id, channel, author, sent, edited, text FROM messages";

pub struct Store(Connection);

impl Store {
    pub fn open(dir: &Path) -> Result<Self, Error> {
        std::fs::create_dir_all(dir)?;
        let mut db = Connection::open(dir.join("chat.db"))?;
        // Die Verwaltung öffnet die Datei auch, während der Server läuft.
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        // Gelöschte Nachrichten auch in der Datei überschreiben.
        db.pragma_update(None, "secure_delete", true)?;
        let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        match transaction.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))? {
            0 => {
                transaction.execute_batch(SCHEMA)?;
                transaction.execute_batch(LOOKS)?;
            }
            1 => transaction.execute_batch(LOOKS)?,
            2 => {}
            _ => return Err("The database is from a newer version".into()),
        }
        transaction.commit()?;
        Ok(Self(db))
    }

    pub fn add_channel(&self, kind: ChannelKind, name: &str) -> Result<(), Error> {
        let name = check_name(name)?;
        let added = self.0.execute(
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
        let changed = self.0.execute(
            "UPDATE OR IGNORE channels SET name = ? WHERE name = ?",
            [new, old.trim()],
        )?;
        if changed == 0 {
            return Err("The old name does not exist or the new one is taken".into());
        }
        Ok(())
    }

    /// Alle Channels mit dem Lesestand einer Person.
    pub fn channels(&self, person: &str) -> Result<Vec<Channel>, Error> {
        let mut query = self.0.prepare_cached(
            "SELECT id, kind, name,
                    (SELECT ifnull(max(m.id), 0) FROM messages m WHERE m.channel = c.id),
                    (SELECT ifnull(max(r.up_to), 0) FROM reads r
                     WHERE r.channel = c.id AND r.person = ?)
             FROM channels c ORDER BY id",
        )?;
        let channels = query.query_map([person], |r| {
            Ok(Channel {
                id: r.get(0)?,
                kind: match r.get::<_, u8>(1)? {
                    0 => ChannelKind::Text,
                    _ => ChannelKind::Voice,
                },
                name: r.get(2)?,
                latest: r.get(3)?,
                read: r.get(4)?,
            })
        })?;
        Ok(channels.collect::<Result<_, _>>()?)
    }

    pub fn looks(&self) -> Result<Vec<(String, Look)>, Error> {
        let mut query = self.0.prepare_cached("SELECT person, look FROM looks")?;
        let looks = query.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let looks = looks.map(|row| {
            let (person, look) = row?;
            Ok((person, serde_json::from_str(&look)?))
        });
        looks.collect()
    }

    pub fn set_look(&self, person: &str, look: &Look) -> Result<(), Error> {
        self.0.execute(
            "INSERT OR REPLACE INTO looks (person, look) VALUES (?, ?)",
            [person, &serde_json::to_string(look)?],
        )?;
        Ok(())
    }

    pub fn has_channel(&self, id: ChannelId, kind: ChannelKind) -> Result<bool, Error> {
        let mut query = self
            .0
            .prepare_cached("SELECT 1 FROM channels WHERE id = ? AND kind = ?")?;
        Ok(query.exists(params![id, kind as u8])?)
    }

    /// Die neuesten Nachrichten vor `before`, älteste zuerst, und ob es noch ältere gibt.
    pub fn history(
        &self,
        channel: ChannelId,
        before: Option<MessageId>,
    ) -> Result<(Vec<Message>, bool), Error> {
        let mut query = self.0.prepare_cached(&format!(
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
            let message = read(row)?;
            bytes += message.text.len();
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
    ) -> Result<Option<Message>, Error> {
        let sent = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
        let sent = sent.as_millis() as i64;
        let transaction = self.0.transaction()?;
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
        mark_read(&transaction, author, channel, id)?;
        transaction.commit()?;
        Ok(Some(Message {
            id,
            channel,
            author: author.to_owned(),
            sent,
            edited: false,
            text: text.to_owned(),
        }))
    }

    pub fn find(&self, author: &str, key: i64) -> Result<Option<Message>, Error> {
        let mut query = self
            .0
            .prepare_cached(&format!("{MESSAGE} WHERE author = ? AND key = ?"))?;
        Ok(query.query_row(params![author, key], read).optional()?)
    }

    /// `None`, wenn es die Nachricht nicht (mehr) gibt oder sie jemand anderem gehört.
    pub fn edit(&self, id: MessageId, author: &str, text: &str) -> Result<Option<Message>, Error> {
        let mut query = self.0.prepare_cached(
            "UPDATE messages SET text = ?, edited = 1 WHERE id = ? AND author = ?
             RETURNING id, channel, author, sent, edited, text",
        )?;
        Ok(query
            .query_row(params![text, id, author], read)
            .optional()?)
    }

    /// Liefert den Channel der gelöschten Nachricht, sonst `None` wie bei `edit`.
    pub fn delete(&self, id: MessageId, author: &str) -> Result<Option<ChannelId>, Error> {
        let mut query = self
            .0
            .prepare_cached("DELETE FROM messages WHERE id = ? AND author = ? RETURNING channel")?;
        Ok(query
            .query_row(params![id, author], |r| r.get(0))
            .optional()?)
    }

    pub fn read(&self, person: &str, channel: ChannelId, up_to: MessageId) -> Result<(), Error> {
        Ok(mark_read(&self.0, person, channel, up_to)?)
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
    })
}
