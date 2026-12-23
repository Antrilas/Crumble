//! Alles, was die App auf diesem PC ablegt. Es liegt neben der EXE und heißt `crumble_…`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use audio::device::Error;
use protocol::identity::{Identity, generate};

pub const SETTINGS: &str = "crumble_settings.json";
/// Solange es sie gibt, ist dieses Gerät angemeldet.
pub const SERVER: &str = "crumble_server.txt";
pub const LAST_SERVER: &str = "crumble_last_server.txt";
pub const LOG: &str = "crumble_log.txt";
pub const OLD_LOG: &str = "crumble_log_old.txt";
/// Schlüssel und dahinter das Zertifikat, an dem der Server dieses Gerät erkennt.
const KEY: &str = "crumble_device.key";
/// Bis Version 0.3.0 lag das Zertifikat in einer eigenen Datei.
const CERTIFICATE: &str = "crumble_device.crt";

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

/// Der Ausweis dieses Geräts, beim ersten Mal neu erzeugt.
pub fn device(folder: &Path) -> Result<Identity, Error> {
    let (path, former) = (folder.join(KEY), folder.join(CERTIFICATE));
    let (key, cert) = match fs::read(&path) {
        Ok(mut key) => {
            let cert = key.split_off(der_length(&key).ok_or("crumble_device.key is damaged")?);
            if !cert.is_empty() {
                return Ok((cert.into(), key.try_into()?));
            }
            let cert = fs::read(&former).map_err(
                |_| "crumble_device.crt is missing. Delete crumble_device.key and sign in again.",
            )?;
            (key, cert)
        }
        // Nur wenn die Datei wirklich fehlt. Sonst würde ein Lesefehler den Ausweis ersetzen.
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let (cert, key) = generate()?;
            (key.secret_der().to_vec(), cert.to_vec())
        }
        Err(e) => return Err(e.into()),
    };
    fs::create_dir_all(folder)?;
    // Erst daneben schreiben, damit bei einem Absturz kein halber Ausweis bleibt.
    let new = folder.join("crumble_device.new");
    fs::write(&new, [&key[..], &cert].concat())?;
    fs::rename(new, path)?;
    let _ = fs::remove_file(former);
    Ok((cert.into(), key.try_into()?))
}

/// Länge des ersten DER-Elements, wenn es vollständig da ist.
fn der_length(data: &[u8]) -> Option<usize> {
    let first = *data.get(1)? as usize;
    let (header, content) = match first {
        0..=0x7F => (2, first),
        // So viele Bytes lang ist die Längenangabe.
        0x81..=0x84 => {
            let header = 2 + (first - 0x80);
            let length = data.get(2..header)?.iter();
            (header, length.fold(0, |n, b| n << 8 | *b as usize))
        }
        _ => return None,
    };
    (data.len() >= header + content).then_some(header + content)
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
    fn device_is_one_file_and_keeps_its_identity() {
        let folder = std::env::temp_dir().join(format!("crumble-key-{}", std::process::id()));
        let (path, former) = (folder.join(KEY), folder.join(CERTIFICATE));
        let first = device(&folder).unwrap();
        assert_eq!(device(&folder).unwrap(), first);
        // Wie bis Version 0.3.0: zwei Dateien.
        fs::write(&path, first.1.secret_der()).unwrap();
        assert!(device(&folder).is_err());
        fs::write(&former, &first.0).unwrap();
        assert_eq!(device(&folder).unwrap(), first);
        assert!(!former.exists());
        assert_eq!(device(&folder).unwrap(), first);
        let whole = fs::read(&path).unwrap();
        for damaged in [&whole[..0], &whole[..50]] {
            fs::write(&path, damaged).unwrap();
            assert!(device(&folder).is_err());
        }
        fs::remove_dir_all(folder).unwrap();
    }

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
