//! Dateien aus dem Internet laden.

use std::ffi::c_void;
use std::ptr::null;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use audio::device::Error;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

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

/// Gilt für die ganze Laufzeit, damit offene Verbindungen wiederverwendet werden.
fn session() -> Result<*mut c_void, Error> {
    static SESSION: Mutex<usize> = Mutex::new(0);
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if *session == 0 {
        let new = unsafe {
            WinHttpOpen(
                w!("Crumble"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if new.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        *session = new as usize;
    }
    Ok(*session as *mut c_void)
}

/// So schnell lädt höchstens, was im Hintergrund geschieht, in Bytes pro Sekunde.
const GENTLE_RATE: f64 = 2_000_000.0;

pub fn get(url: &str, limit: usize) -> Result<Vec<u8>, Error> {
    load(url, limit, false)
}

/// Für große Dateien nebenbei: gebremst, damit ein Gespräch nicht darunter leidet.
pub fn get_gently(url: &str, limit: usize) -> Result<Vec<u8>, Error> {
    load(url, limit, true)
}

/// WinHTTP prüft Zertifikate, folgt Weiterleitungen und kennt den Proxy des Systems.
fn load(url: &str, limit: usize, gently: bool) -> Result<Vec<u8>, Error> {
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
        let connection = Handle::new(WinHttpConnect(session()?, &HSTRING::from(host), port, 0))?;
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
            if data.len() > limit {
                return Err("The download is too large".into());
            }
            if gently {
                thread::sleep(Duration::from_secs_f64(f64::from(read) / GENTLE_RATE));
            }
        }
    }
}
