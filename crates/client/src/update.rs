//! Holt neue Versionen aus den Releases auf GitHub.
//!
//! Neben der EXE liegt dort `version.txt` mit Versionsnummer und SHA-256 der EXE. Die laufende
//! EXE lässt sich unter Windows nicht überschreiben, aber umbenennen. So liegt die neue sofort an
//! ihrem Platz und gilt ab dem nächsten Start.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;
use std::{fs, thread};

use audio::device::Error;
use aws_lc_rs::digest::{SHA256, digest};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/Antrilas/Crumble/releases/latest/download/";
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Schützt vor unsinnigen Antworten.
const MAX_SIZE: usize = 100 << 20;

pub enum Update {
    /// Nach einem Neustart läuft diese Version.
    Ready(String),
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
        loop {
            // Rest des vorigen Updates.
            let _ = fs::remove_file(exe.with_extension("old"));
            match newer() {
                Ok(Some((version, hash))) => match install(&exe, &hash) {
                    Ok(()) => return on_update(Update::Ready(version)),
                    Err(e) => on_update(Update::Failed(version, e.to_string())),
                },
                Ok(None) if is_asked => on_update(Update::Latest),
                Err(e) if is_asked => on_update(Update::Unknown(e.to_string())),
                _ => {}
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
    let text = String::from_utf8(download(&address("version.txt"))?)?;
    let mut words = text.split_whitespace();
    let (Some(version), Some(hash)) = (words.next(), words.next()) else {
        return Err("version.txt is incomplete".into());
    };
    let is_newer = number(version).ok_or("Unknown version")? > number(VERSION).unwrap_or_default();
    Ok(is_newer.then(|| (version.to_owned(), hash.to_lowercase())))
}

fn number(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let number = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(number)
}

fn install(exe: &Path, hash: &str) -> Result<(), Error> {
    let data = download(&address("crumble.exe"))?;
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

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, Error> {
        match raw.is_null() {
            true => Err(windows::core::Error::from_thread().into()),
            false => Ok(Self(raw)),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// WinHTTP prüft Zertifikate, folgt Weiterleitungen und kennt den Proxy des Systems.
fn download(url: &str) -> Result<Vec<u8>, Error> {
    let (scheme, rest) = url.split_once("://").ok_or("Invalid address")?;
    let (host, path) = rest.split_once('/').ok_or("Invalid address")?;
    let secure = scheme == "https";
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, port.parse()?),
        None => (host, if secure { 443 } else { 80 }),
    };
    let flags = match secure {
        true => WINHTTP_FLAG_SECURE,
        false => WINHTTP_OPEN_REQUEST_FLAGS(0),
    };
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Crumble"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(format!("/{path}")),
            PCWSTR::null(),
            PCWSTR::null(),
            null(),
            flags,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let (mut status, mut size) = (0u32, 4u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            std::ptr::null_mut(),
        )?;
        if status != 200 {
            return Err(format!("The server answered with status {status}").into());
        }
        let mut data = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0;
            let space = buffer.len() as u32;
            WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), space, &mut read)?;
            if read == 0 {
                return Ok(data);
            }
            data.extend_from_slice(&buffer[..read as usize]);
            if data.len() > MAX_SIZE {
                return Err("The download is too large".into());
            }
        }
    }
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
