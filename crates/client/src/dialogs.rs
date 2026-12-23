//! Die Dateidialoge von Windows. Sie warten auf den Nutzer und laufen darum in eigenen Threads.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{PCWSTR, PWSTR, w};

use crate::app::{App, with_app};
use crate::editor;

/// Platz für viele ausgewählte Dateien.
const ROOM: usize = 32 * 1024;

fn in_background<T: Send + 'static>(
    ask: impl FnOnce(HWND) -> Option<T> + Send + 'static,
    then: impl FnOnce(&mut App, T) + Send + 'static,
) {
    let owner = editor::window().0 as usize;
    std::thread::spawn(move || {
        if let Some(answer) = ask(HWND(owner as _)) {
            let _ = slint::invoke_from_event_loop(move || with_app(|app| then(app, answer)));
        }
    });
}

fn dialog(owner: HWND, buffer: &mut [u16]) -> OPENFILENAMEW {
    OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: w!("All files\0*.*\0"),
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        Flags: OFN_EXPLORER | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    }
}

pub fn choose_files(then: impl FnOnce(&mut App, Vec<PathBuf>) + Send + 'static) {
    let ask = |owner| {
        let mut buffer = vec![0; ROOM];
        let mut dialog = dialog(owner, &mut buffer);
        dialog.Flags |= OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST;
        if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
            return None;
        }
        // Eine Datei steht ganz da, bei mehreren erst der Ordner und dann die Namen.
        let mut parts = buffer
            .split(|c| *c == 0)
            .take_while(|part| !part.is_empty())
            .map(|part| PathBuf::from(OsString::from_wide(part)));
        let first = parts.next()?;
        let mut files: Vec<_> = parts.map(|name| first.join(name)).collect();
        if files.is_empty() {
            files.push(first);
        }
        Some(files)
    };
    in_background(ask, then);
}

/// `name` ist nur ein Vorschlag.
pub fn choose_target(name: String, then: impl FnOnce(&mut App, PathBuf) + Send + 'static) {
    let ask = move |owner| {
        let mut buffer = vec![0; ROOM];
        for (to, from) in buffer.iter_mut().zip(name.encode_utf16()) {
            *to = from;
        }
        let folder = downloads();
        let mut dialog = dialog(owner, &mut buffer);
        dialog.Flags |= OFN_OVERWRITEPROMPT;
        dialog.lpstrInitialDir = PCWSTR(folder.as_ptr());
        if !unsafe { GetSaveFileNameW(&mut dialog) }.as_bool() {
            return None;
        }
        let end = buffer.iter().position(|c| *c == 0)?;
        Some(OsString::from_wide(&buffer[..end]).into())
    };
    in_background(ask, then);
}

/// Mit Null am Ende, leer lässt Windows selbst wählen.
fn downloads() -> Vec<u16> {
    let folder = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).map(|path| {
            let folder = path.as_wide().to_vec();
            CoTaskMemFree(Some(path.0 as _));
            folder
        })
    };
    folder.unwrap_or_default().into_iter().chain([0]).collect()
}

/// Zeigt die Datei im Explorer, geöffnet wird sie nicht.
pub fn reveal(path: &Path) {
    let mut argument: Vec<u16> = "/select,\"".encode_utf16().collect();
    argument.extend(path.as_os_str().encode_wide());
    argument.push(u16::from(b'"'));
    let _ = Command::new("explorer.exe")
        .raw_arg(OsString::from_wide(&argument))
        .spawn();
}
