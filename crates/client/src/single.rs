//! Pro Datenordner läuft die App nur einmal. Ein zweiter Start holt das Fenster der ersten nach
//! vorn, denn das ist nach dem Schließen nur versteckt.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

use crate::tray;

/// Solange es das gibt, startet mit denselben Daten keine zweite App.
pub struct Single(HANDLE);

impl Single {
    /// `None`, wenn die App schon läuft. Sie zeigt dann ihr Fenster.
    pub fn start(data: &Path) -> windows::core::Result<Option<Self>> {
        let mut hasher = DefaultHasher::new();
        let folder = data.canonicalize().unwrap_or_else(|_| data.into());
        folder.hash(&mut hasher);
        let name = format!("Local\\Crumble-{:016x}", hasher.finish());
        unsafe {
            let show = CreateEventW(None, false, false, &HSTRING::from(format!("{name}-show")))?;
            let name = HSTRING::from(name);
            let lock = CreateMutexW(None, false, &name)?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                // Nur wer selbst gerade vorn ist, darf das weitergeben.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                SetEvent(show)?;
                return Ok(None);
            }
            let show = show.0 as usize;
            std::thread::spawn(move || {
                while WaitForSingleObject(HANDLE(show as _), INFINITE).0 == 0 {
                    let _ = slint::invoke_from_event_loop(tray::open);
                }
            });
            Ok(Some(Self(lock)))
        }
    }
}

impl Drop for Single {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
