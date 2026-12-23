//! Kleines Protokoll neben der EXE, damit sich Fehler auch hinterher finden lassen.
//!
//! Es soll sich bedenkenlos weitergeben lassen: nie Nachrichten, Namen, Schlüssel oder Adressen
//! hineinschreiben. Falls doch eine IP-Adresse in einer Fehlermeldung steckt, wird sie ersetzt.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::files;

/// Ist die Datei größer, beginnt eine neue, und nur die vorige bleibt liegen.
const MAX_SIZE: u64 = 500_000;

static LOG: Mutex<Option<(PathBuf, File)>> = Mutex::new(None);

/// Vorher geht alles verloren. Scheitert es, läuft die App ohne Protokoll.
pub fn start(folder: &Path) {
    let path = folder.join(files::LOG);
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_SIZE) {
        let _ = fs::rename(&path, folder.join(files::OLD_LOG));
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
        *LOG.lock().unwrap_or_else(PoisonError::into_inner) = Some((path, file));
    }
    std::panic::set_hook(Box::new(|info| {
        // Zusammengesetzte Meldungen können Text aus dem Chat enthalten, darum nur feste.
        let text = info.payload().downcast_ref::<&str>().unwrap_or(&"");
        let place = info.location().map_or(String::new(), |l| {
            let file = l.file().rsplit(['/', '\\']).next().unwrap_or_default();
            format!("{file}:{}", l.line())
        });
        write(&format!("Crash at {place} {text}"));
    }));
}

/// Nie aus der Audio-Verarbeitung aufrufen, es schreibt auf die Festplatte.
pub fn write(text: &str) {
    // Nur versuchen: Stürzt die App hier drin ab, darf das Protokoll sie nicht festhalten.
    let Ok(mut log) = LOG.try_lock() else {
        return;
    };
    if let Some((_, file)) = &mut *log {
        let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = file.write_all(format!("{time}  {}\r\n", clean(text)).as_bytes());
    }
}

pub fn path() -> Option<PathBuf> {
    let log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.as_ref().map(|(path, _)| path.clone())
}

/// Eine Zeile ohne IP-Adressen und ohne Text in Anführungszeichen, das sind Namen von Geräten.
fn clean(text: &str) -> String {
    let mut out = String::new();
    for (i, part) in text.split('"').enumerate() {
        if i % 2 == 1 {
            out += "\"…\"";
            continue;
        }
        for word in part.split_inclusive(|c: char| c.is_whitespace() || "(),;=/".contains(c)) {
            let core = word.trim_matches(|c: char| !c.is_alphanumeric() && !":[]".contains(c));
            let bare = core.trim_end_matches(':').trim_matches(['[', ']']);
            let is_address = [core, bare]
                .iter()
                .any(|s| s.parse::<IpAddr>().is_ok() || s.parse::<SocketAddr>().is_ok());
            match is_address {
                true => out += &word.replace(core, "<address>"),
                false => out += word,
            }
        }
    }
    out.replace(|c: char| c.is_control(), " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_quotes_are_removed() {
        for (text, expected) in [
            ("lost 192.0.2.1:47800.", "lost <address>."),
            ("(192.0.2.1)", "(<address>)"),
            ("192.0.2.1: gone", "<address> gone"),
            ("to [2001:db8::1]:443, x", "to <address>, x"),
            ("peer=2001:db8::1", "peer=<address>"),
            (
                "No device with \"Anna's\" in\nits name",
                "No device with \"…\" in its name",
            ),
            (
                "Crumble 0.4.0 at 11:15:02 std::fmt",
                "Crumble 0.4.0 at 11:15:02 std::fmt",
            ),
        ] {
            assert_eq!(clean(text), expected);
        }
    }
}
