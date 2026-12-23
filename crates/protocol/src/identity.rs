//! Schlüssel und Zertifikat von Server oder Gerät. Werden beim ersten Start erzeugt und danach
//! wiederverwendet, damit der Fingerabdruck gleich bleibt.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::net::{Error, SERVER_NAME};

pub type Identity = (CertificateDer<'static>, PrivateKeyDer<'static>);

pub fn generate() -> Result<Identity, Error> {
    let new = rcgen::generate_simple_self_signed([SERVER_NAME.to_owned()])?;
    let key = PrivatePkcs8KeyDer::from(new.signing_key.serialize_der());
    Ok((new.cert.der().clone(), key.into()))
}

/// Für den Server. Der Client legt die Dateien unter eigenen Namen ab.
pub fn load_or_create(dir: &Path) -> Result<Identity, Error> {
    load_or_create_as(dir, "zertifikat.der", "schluessel.der")
}

pub fn load_or_create_as(dir: &Path, cert: &str, key: &str) -> Result<Identity, Error> {
    let (cert_path, key_path) = (dir.join(cert), dir.join(key));
    match (fs::read(&cert_path), fs::read(&key_path)) {
        (Ok(cert), Ok(key)) => Ok((cert.into(), PrivatePkcs8KeyDer::from(key).into())),
        // Nur neu erzeugen, wenn wirklich beides fehlt. Sonst würde ein Lesefehler die
        // Identität ersetzen, und niemand würde sie wiedererkennen.
        (Err(a), Err(b)) if a.kind() == ErrorKind::NotFound && b.kind() == ErrorKind::NotFound => {
            let (cert, key) = generate()?;
            fs::create_dir_all(dir)?;
            write_private(&key_path, key.secret_der())?;
            fs::write(&cert_path, &cert)?;
            Ok((cert, key))
        }
        _ => Err(format!(
            "{} and {} are not both readable",
            cert_path.display(),
            key_path.display()
        )
        .into()),
    }
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(data)
}
