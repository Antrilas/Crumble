//! Die App mit Fenster.
#![windows_subsystem = "windows"]

mod app;
mod preferences;
mod profile;
mod statistics;

use audio::device::Error;
use claudecord_client::{AudioOptions, default_data};

slint::include_modules!();

fn main() -> Result<(), Error> {
    let mut data = default_data()?;
    let mut audio = AudioOptions::default();
    let mut server = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Alles zum Testen: mehrere Clients auf einem Rechner, ohne sich zu hören, an
            // einem anderen Server.
            "--daten" => data = args.next().ok_or("Folder missing")?.into(),
            "--stumm" => audio.silent = true,
            "--server" => server = args.next(),
            _ => return Err(format!("Unknown option {arg}").into()),
        }
    }
    app::run(data, audio, server)
}
