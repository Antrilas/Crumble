//! Alles, was die App auf diesem PC ablegt. Es liegt neben der EXE und heißt `crumble_…`.

use std::fs;
use std::path::{Path, PathBuf};

use audio::device::Error;

pub const SETTINGS: &str = "crumble_settings.json";
/// Solange es sie gibt, ist dieses Gerät angemeldet.
pub const SERVER: &str = "crumble_server.txt";
pub const LAST_SERVER: &str = "crumble_last_server.txt";
pub const CERTIFICATE: &str = "crumble_device.crt";
pub const KEY: &str = "crumble_device.key";

/// Namen bis Version 0.2.0. Der Schlüssel steht hinten, an ihm ist der fertige Umzug zu erkennen.
const FORMER: [(&str, &str); 5] = [
    ("einstellungen.json", SETTINGS),
    ("server.txt", SERVER),
    ("last-server.txt", LAST_SERVER),
    ("zertifikat.der", CERTIFICATE),
    ("schluessel.der", KEY),
];

/// Der Ordner der EXE.
pub fn default_folder() -> Result<PathBuf, Error> {
    let exe = std::env::current_exe()?;
    Ok(exe.parent().ok_or("The app has no folder")?.to_owned())
}

/// Holt die Dateien, die bis Version 0.2.0 in `%APPDATA%\\claudecord` lagen.
pub fn move_from_appdata(folder: &Path) -> Result<(), Error> {
    match std::env::var_os("APPDATA") {
        Some(base) => move_from(&PathBuf::from(base).join("claudecord"), folder),
        None => Ok(()),
    }
}

fn move_from(former: &Path, folder: &Path) -> Result<(), Error> {
    if folder.join(KEY).exists() || !former.join("schluessel.der").exists() {
        return Ok(());
    }
    let present = || FORMER.iter().filter(|(old, _)| former.join(old).exists());
    // Kopieren statt umbenennen, die EXE kann auf einem anderen Laufwerk liegen. Gelöscht wird
    // erst, wenn alles angekommen ist.
    for (old, new) in present() {
        if let Err(e) = fs::copy(former.join(old), folder.join(new)) {
            for (_, new) in present() {
                let _ = fs::remove_file(folder.join(new));
            }
            return Err(e.into());
        }
    }
    for (old, _) in present() {
        let _ = fs::remove_file(former.join(old));
    }
    // Klappt nur, wenn der Ordner leer ist.
    let _ = fs::remove_dir(former);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn former_files_move_once() {
        let base = std::env::temp_dir().join(format!("crumble-move-{}", std::process::id()));
        let (former, folder) = (base.join("alt"), base.join("neu"));
        fs::create_dir_all(&folder).unwrap();
        move_from(&former, &folder).unwrap();
        for text in ["eins", "zwei"] {
            fs::create_dir_all(&former).unwrap();
            for name in ["schluessel.der", "zertifikat.der", "server.txt"] {
                fs::write(former.join(name), text).unwrap();
            }
            move_from(&former, &folder).unwrap();
            // Was schon neben der EXE liegt, bleibt.
            for name in [KEY, CERTIFICATE, SERVER] {
                assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), "eins");
            }
            assert_eq!(former.exists(), text == "zwei");
        }
        assert!(!folder.join(SETTINGS).exists());
        fs::remove_dir_all(base).unwrap();
    }
}
