//! Holt neue Versionen aus den Releases auf GitHub.
//!
//! Neben der EXE liegt dort `version.txt` mit Versionsnummer und SHA-256 der EXE. Die laufende
//! EXE lässt sich unter Windows nicht überschreiben, aber umbenennen. So liegt die neue sofort an
//! ihrem Platz und gilt ab dem nächsten Start.

use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use std::{fs, thread};

use audio::device::Error;
use aws_lc_rs::digest::{SHA256, digest};

use crate::{log, web};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/Antrilas/Crumble/releases/latest/download/";
const INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Ließ sich eine Version nicht einspielen, versucht es die App erst danach von selbst wieder.
const RETRY: Duration = Duration::from_secs(6 * 60 * 60);
/// Schützt vor unsinnigen Antworten.
const MAX_SIZE: usize = 100 << 20;
const MAX_NOTES: usize = 256 << 10;

pub enum Update {
    /// Nach einem Neustart läuft diese Version. Dazu die Neuerungen, leer ohne Angaben.
    Ready(String, String),
    /// Version und Grund, warum sie sich nicht einspielen ließ.
    Failed(String, String),
    /// Es gibt nichts Neueres.
    Latest,
    /// Die Suche hat nicht geklappt.
    Unknown(String),
}

/// Sucht jetzt, danach regelmäßig und bei jeder Nachricht an den zurückgegebenen Sender, bis ein
/// Update eingespielt ist. Nur auf Nachfrage meldet es auch, dass es nichts Neues gibt.
pub fn watch(on_update: impl Fn(Update) + Send + 'static) -> Sender<()> {
    let (ask, asked) = mpsc::channel();
    thread::spawn(move || {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut is_asked = false;
        let mut failed: Option<(String, Instant)> = None;
        let mut last_error = String::new();
        loop {
            // Rest des vorigen Updates.
            let _ = fs::remove_file(exe.with_extension("old"));
            let found = newer();
            if found.is_ok() {
                last_error.clear();
            }
            match found {
                // Sonst lüde sie alle paar Minuten die ganze EXE und meldete sich jedes Mal.
                Ok(Some((version, _)))
                    if !is_asked
                        && failed
                            .as_ref()
                            .is_some_and(|(v, when)| *v == version && when.elapsed() < RETRY) => {}
                Ok(Some((version, hash))) => match install(&exe, &hash) {
                    Ok(()) => {
                        log::write(&format!("Update {version} is ready, restart to use it"));
                        return on_update(Update::Ready(version, notes()));
                    }
                    Err(e) => {
                        log::write(&format!("Update {version} failed: {e}"));
                        failed = Some((version.clone(), Instant::now()));
                        on_update(Update::Failed(version, e.to_string()));
                    }
                },
                Ok(None) if is_asked => on_update(Update::Latest),
                Ok(None) => {}
                Err(e) => {
                    let error = e.to_string();
                    // Ohne Internet stünde sonst alle paar Minuten dasselbe im Protokoll.
                    if error != last_error {
                        log::write(&format!("Update check failed: {error}"));
                        last_error.clone_from(&error);
                    }
                    if is_asked {
                        on_update(Update::Unknown(error));
                    }
                }
            }
            is_asked = match asked.recv_timeout(INTERVAL) {
                Ok(()) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    });
    ask
}

fn address(file: &str) -> String {
    // Zum Ausprobieren an einem eigenen Webserver, nie in der ausgelieferten App.
    if cfg!(debug_assertions)
        && let Ok(base) = std::env::var("CRUMBLE_UPDATES")
    {
        return base + file;
    }
    RELEASES.to_owned() + file
}

/// Version und Prüfsumme, wenn es etwas Neueres gibt.
fn newer() -> Result<Option<(String, String)>, Error> {
    let text = String::from_utf8(web::get(&address("version.txt"), MAX_SIZE)?)?;
    let mut words = text.split_whitespace();
    let (Some(version), Some(hash)) = (words.next(), words.next()) else {
        return Err("version.txt is incomplete".into());
    };
    let is_newer = number(version).ok_or("Unknown version")? > number(VERSION).unwrap_or_default();
    Ok(is_newer.then(|| (version.to_owned(), hash.to_lowercase())))
}

/// Fehlen sie, zeigt die neue Version sie nach dem Neustart.
fn notes() -> String {
    let text = web::get(&address("notes.md"), MAX_NOTES);
    let text = text.and_then(|data| Ok(String::from_utf8(data)?));
    text.unwrap_or_else(|e| {
        log::write(&format!("No update notes: {e}"));
        String::new()
    })
}

fn number(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let number = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(number)
}

fn install(exe: &Path, hash: &str) -> Result<(), Error> {
    log::write("Downloading an update");
    let data = web::get_gently(&address("crumble.exe"), MAX_SIZE)?;
    let actual = digest(&SHA256, &data);
    let actual: String = actual.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    if actual != hash {
        return Err("The download is damaged".into());
    }
    let (new, old) = (exe.with_extension("new"), exe.with_extension("old"));
    fs::write(&new, data)?;
    fs::rename(exe, &old)?;
    if let Err(e) = fs::rename(&new, exe) {
        // Ohne EXE ließe sich die App nicht mehr starten.
        fs::rename(&old, exe)?;
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        assert!(number("0.10.0") > number("0.9.12"));
        assert!(number(VERSION).is_some());
        for text in ["", "1", "1.2", "1.2.3.4", "1.2.x", "v1.2.3"] {
            assert_eq!(number(text), None, "{text}");
        }
    }
}
