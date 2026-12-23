//! Die App mit Fenster.
#![windows_subsystem = "windows"]

mod app;
mod clipboard;
mod dialogs;
mod editor;
mod gifs;
mod media;
mod pictures;
mod preferences;
mod profile;
mod single;
mod statistics;
mod tray;

use audio::device::Error;
use claudecord_client::{AudioOptions, files, log, update};

slint::include_modules!();

fn main() -> Result<(), Error> {
    let mut data = None;
    let mut audio = AudioOptions::default();
    let mut server = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Alles zum Testen: mehrere Clients auf einem Rechner, ohne sich zu hören, an
            // einem anderen Server.
            "--daten" => data = Some(args.next().ok_or("Folder missing")?.into()),
            "--stumm" => audio.silent = true,
            "--server" => server = args.next(),
            _ => return Err(format!("Unknown option {arg}").into()),
        }
    }
    let data = match data {
        Some(data) => data,
        None => {
            let folder = files::default_folder()?;
            // Klappt es nicht, meldet man sich neu an. Daran soll kein Start scheitern.
            let _ = files::move_from_appdata(&folder);
            folder
        }
    };
    let _ = std::fs::create_dir_all(&data);
    let Some(single) = single::Single::start(&data)? else {
        return Ok(());
    };
    log::start(&data);
    log::write(&format!("Crumble {} started", update::VERSION));
    let result = app::run(data, audio, server, single);
    match &result {
        Ok(()) => log::write("Closed"),
        Err(e) => log::write(&format!("Stopped: {e}")),
    }
    result
}
