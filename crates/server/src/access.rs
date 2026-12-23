//! Wer auf den Server darf.
//!
//! Jedes Konto und jedes Gerät ist eine Datei: `konten/<SHA-256 des Namens>` mit den Daten des
//! Kontos und `geraete/<Fingerabdruck>` mit dem Namen der Person. Die Befehle zur Verwaltung
//! wirken dadurch sofort, auch wenn der Server läuft.
//!
//! Geräte aus der Zeit vor den Konten gibt es auch ohne Konto. Sie bleiben zugelassen, und ihr
//! Name ist für andere vergeben.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::Argon2;
use aws_lc_rs::{constant_time, digest, rand};
use protocol::net::{Error, Fingerprint};
use protocol::{MAX_NAME, MAX_PASSWORD, MIN_PASSWORD, closed, forbidden_in_name};
use serde::{Deserialize, Serialize};

/// So viele Konten dürfen höchstens auf Freischaltung warten. Begrenzt Unfug von Fremden.
const MAX_PENDING: usize = 20;

#[derive(Serialize, Deserialize, Clone)]
pub struct Account {
    pub name: String,
    /// Erst danach ist eine Anmeldung möglich.
    pub active: bool,
    /// Wurde noch nie freigeschaltet, ist also neu und nicht gesperrt.
    pub waiting: bool,
    /// Sekunden seit 1970.
    pub created: u64,
    salt: String,
    hash: String,
}

impl Account {
    /// Ändert sich mit jedem Passwort, auch bei einem neuen Konto unter demselben Namen.
    pub fn stamp(&self) -> &str {
        &self.hash
    }

    fn has_password(&self, password: &str) -> Result<bool, Error> {
        let hash = hash(password, &self.salt)?;
        let same = constant_time::verify_slices_are_equal(hash.as_bytes(), self.hash.as_bytes());
        Ok(same.is_ok())
    }

    fn set_password(&mut self, password: &str) -> Result<(), Error> {
        let mut salt = [0; 16];
        rand::fill(&mut salt).map_err(|_| "No randomness available")?;
        self.salt = hex(&salt);
        self.hash = hash(password, &self.salt)?;
        Ok(())
    }
}

/// Warum jemand nicht hereinkommt, mit einem Code aus [`closed`].
#[derive(Debug)]
pub struct Refusal {
    pub code: u32,
    pub reason: String,
}

impl Refusal {
    fn new(code: u32, reason: &str) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
}

impl<E: Into<Error>> From<E> for Refusal {
    fn from(e: E) -> Self {
        Self {
            code: closed::REFUSED,
            reason: e.into().to_string(),
        }
    }
}

pub struct Access {
    accounts: PathBuf,
    devices: PathBuf,
    /// Passwörter zu prüfen braucht absichtlich viel Rechenzeit und Speicher, darum immer nur
    /// eines zugleich. Schützt auch Prüfen und Anlegen eines Namens.
    busy: Mutex<()>,
}

impl Access {
    pub fn open(dir: &Path) -> io::Result<Self> {
        let access = Self {
            accounts: dir.join("konten"),
            devices: dir.join("geraete"),
            busy: Mutex::default(),
        };
        fs::create_dir_all(&access.accounts)?;
        fs::create_dir_all(&access.devices)?;
        Ok(access)
    }

    /// Prüft ein Gerät und liefert den Namen der Person.
    pub fn login(&self, device: Fingerprint) -> Result<String, Refusal> {
        let name = match fs::read_to_string(self.device_path(device)) {
            Ok(name) => name,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(Refusal::new(closed::SIGNED_OUT, "Please sign in"));
            }
            Err(e) => return Err(e.into()),
        };
        match self.account(&name)? {
            Some(account) if !account.active => {
                Err(Refusal::new(closed::SIGNED_OUT, "Your account is blocked"))
            }
            _ => Ok(name),
        }
    }

    /// Meldet ein Gerät mit Name und Passwort an, es kommt danach ohne aus.
    pub fn sign_in(
        &self,
        device: Fingerprint,
        name: &str,
        password: &str,
    ) -> Result<String, Refusal> {
        let account = self.check_password(name, password)?;
        fs::write(self.device_path(device), &account.name)?;
        Ok(account.name)
    }

    /// Prüft Name und Passwort eines freigeschalteten Kontos.
    pub fn check_password(&self, name: &str, password: &str) -> Result<Account, Refusal> {
        const WRONG: &str = "Wrong username or password";
        let _busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let account = self.account(name.trim())?.ok_or(WRONG)?;
        if !account.has_password(password)? {
            return Err(WRONG.into());
        }
        if account.waiting {
            let reason = "Your account is not activated yet";
            return Err(Refusal::new(closed::PENDING, reason));
        }
        if !account.active {
            return Err("Your account is blocked".into());
        }
        Ok(account)
    }

    /// Was an einem neuen Konto schon ohne Blick auf die anderen nicht geht.
    pub fn check_new(name: &str, password: &str) -> Result<(), Error> {
        check_user_name(name)?;
        check_new_password(password)
    }

    /// Legt ein Konto an, das noch freigeschaltet werden muss. Sofort frei ist es nur für die
    /// allererste Person, sonst könnte auf einem neuen Server niemand freischalten, und für
    /// Geräte, die schon vor den Konten zugelassen waren. Dann ist die Antwort `true`.
    pub fn register(&self, device: Fingerprint, name: &str, password: &str) -> Result<bool, Error> {
        let name = check_user_name(name)?;
        check_new_password(password)?;
        let _busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let taken = || Error::from(format!("The name \"{name}\" is already taken"));
        if self.account(name)?.is_some() {
            return Err(taken());
        }
        let own = self.device_path(device);
        let devices = self.devices()?;
        let mut known = devices.iter().filter(|(_, n)| same(n, name)).peekable();
        let is_known = known.peek().is_some();
        if is_known && !known.any(|(path, _)| *path == own) {
            return Err(taken());
        }
        let is_first = devices.is_empty() && self.accounts()?.is_empty();
        let admitted = is_known || is_first;
        if !admitted && self.waiting()?.len() >= MAX_PENDING {
            return Err("Too many accounts are waiting for activation right now".into());
        }

        let created = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut account = Account {
            // Am Namen hängen auch die alten Nachrichten, darum genau so geschrieben wie bisher.
            name: match devices.iter().find(|(path, _)| is_known && *path == own) {
                Some((_, name)) => name.clone(),
                None => name.to_owned(),
            },
            active: admitted,
            waiting: !admitted,
            created,
            hash: String::new(),
            salt: String::new(),
        };
        account.set_password(password)?;
        self.save(&account)?;
        Ok(admitted)
    }

    /// Ändert das Passwort. Zugelassen bleibt nur das Gerät, von dem die Änderung kommt.
    pub fn change_password(
        &self,
        device: Fingerprint,
        name: &str,
        old: &str,
        new: &str,
    ) -> Result<(), Error> {
        check_new_password(new)?;
        let _busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let account = self.account(name)?;
        let mut account = account.ok_or("You do not have an account with a password yet")?;
        if !account.has_password(old)? {
            return Err("The current password is wrong".into());
        }
        account.set_password(new)?;
        self.save(&account)?;
        let own = self.device_path(device);
        for (path, person) in self.devices()? {
            if path != own && same(&person, name) {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    /// Meldet ein Gerät ab. Ohne Konto käme es nie wieder herein, dann bleibt es zugelassen.
    pub fn sign_out(&self, device: Fingerprint) -> Result<(), Error> {
        let path = self.device_path(device);
        if self.account(&fs::read_to_string(&path)?)?.is_some() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Alle Konten, die ältesten zuerst.
    pub fn accounts(&self) -> Result<Vec<Account>, Error> {
        let mut accounts = Vec::new();
        for (path, text) in entries(&self.accounts)? {
            // Reste eines abgebrochenen Schreibvorgangs.
            if path.extension().is_none() {
                accounts.push(serde_json::from_str::<Account>(&text)?);
            }
        }
        accounts.sort_by(|a, b| (a.created, &a.name).cmp(&(b.created, &b.name)));
        Ok(accounts)
    }

    /// Schaltet ein Konto frei oder sperrt es.
    pub fn set_active(&self, name: &str, active: bool) -> Result<(), Error> {
        let account = self.account(name)?;
        let mut account = account.ok_or_else(|| format!("No account named \"{name}\""))?;
        account.active = active;
        account.waiting = false;
        self.save(&account)
    }

    /// Ob es noch dasselbe Konto mit demselben Passwort ist, siehe [`Account::stamp`].
    pub fn is_active(&self, name: &str, stamp: &str) -> Result<bool, Error> {
        let account = self.account(name)?;
        Ok(account.is_some_and(|a| a.active && a.hash == stamp))
    }

    /// Vergibt ein zufälliges Passwort und meldet alle Geräte ab.
    pub fn reset_password(&self, name: &str) -> Result<String, Error> {
        let _busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let account = self.account(name)?;
        let mut account = account.ok_or_else(|| format!("No account named \"{name}\""))?;
        let mut random = [0; 6];
        rand::fill(&mut random).map_err(|_| "No randomness available")?;
        let password = hex(&random);
        account.set_password(&password)?;
        self.save(&account)?;
        for (path, person) in self.devices()? {
            if same(&person, name) {
                fs::remove_file(path)?;
            }
        }
        Ok(password)
    }

    /// Schaltet ein neues Konto frei, aber kein gesperrtes.
    pub fn admit_waiting(&self, name: &str) -> Result<(), Error> {
        match self.account(name)? {
            Some(account) if account.waiting => self.set_active(name, true),
            _ => Err(format!("\"{name}\" is not waiting for activation").into()),
        }
    }

    /// Namen der neuen Konten.
    pub fn waiting(&self) -> Result<Vec<String>, Error> {
        let accounts = self.accounts()?.into_iter();
        Ok(accounts.filter(|a| a.waiting).map(|a| a.name).collect())
    }

    /// Namen aller, die herein dürfen oder gesperrt sind, mit und ohne Konto.
    pub fn users(&self) -> Result<Vec<String>, Error> {
        let accounts = self.accounts()?.into_iter();
        let mut names: Vec<_> = accounts.filter(|a| !a.waiting).map(|a| a.name).collect();
        names.extend(self.without_account()?);
        names.sort_by_key(|name| name.to_lowercase());
        Ok(names)
    }

    /// Personen, deren Geräte noch ohne Konto zugelassen sind.
    pub fn without_account(&self) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        for (_, name) in self.devices()? {
            if self.account(&name)?.is_none() && !names.contains(&name) {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Entfernt Konto und Geräte einer Person. Liefert, wie viele Einträge es waren.
    pub fn remove(&self, name: &str) -> io::Result<usize> {
        let _busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let mut paths = vec![self.account_path(name)];
        paths.retain(|p| p.exists());
        let devices = self.devices()?.into_iter();
        paths.extend(devices.filter(|(_, n)| same(n, name)).map(|d| d.0));
        for path in &paths {
            fs::remove_file(path)?;
        }
        Ok(paths.len())
    }

    fn account(&self, name: &str) -> Result<Option<Account>, Error> {
        match fs::read(self.account_path(name)) {
            Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Erst daneben schreiben, damit nie eine halbe Datei zu sehen ist.
    fn save(&self, account: &Account) -> Result<(), Error> {
        let path = self.account_path(&account.name);
        let new = path.with_extension("neu");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let mut file = options.open(&new)?;
        file.write_all(&serde_json::to_vec(account)?)?;
        file.sync_all()?;
        Ok(fs::rename(new, path)?)
    }

    fn account_path(&self, name: &str) -> PathBuf {
        let name = name.trim().to_lowercase();
        let hash = digest::digest(&digest::SHA256, name.as_bytes());
        self.accounts.join(hex(hash.as_ref()))
    }

    fn device_path(&self, device: Fingerprint) -> PathBuf {
        self.devices.join(device.to_string())
    }

    fn devices(&self) -> io::Result<Vec<(PathBuf, String)>> {
        entries(&self.devices)
    }
}

/// Groß- und Kleinschreibung unterscheidet keine Personen.
pub fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn hash(password: &str, salt: &str) -> Result<String, Error> {
    let mut out = [0; 32];
    // Argon2id mit 19 MiB, wie von OWASP empfohlen.
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt.as_bytes(), &mut out)
        .map_err(|e| format!("Cannot check the password: {e}"))?;
    Ok(hex(&out))
}

fn check_new_password(password: &str) -> Result<(), Error> {
    match password.len() {
        0..MIN_PASSWORD => {
            Err(format!("The password needs at least {MIN_PASSWORD} characters").into())
        }
        MIN_PASSWORD..=MAX_PASSWORD => Ok(()),
        _ => Err("The password is too long".into()),
    }
}

/// Strenger als [`check_name`].
fn check_user_name(name: &str) -> Result<&str, Error> {
    let name = check_name(name)?;
    if forbidden_in_name(name).is_some() {
        return Err("Usernames may only contain letters, digits, spaces and _ - .".into());
    }
    Ok(name)
}

/// Für Personen und Channels.
pub fn check_name(name: &str) -> Result<&str, Error> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(format!("The name must have 1 to {MAX_NAME} characters").into());
    }
    Ok(name)
}

fn entries(dir: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        match fs::read_to_string(&path) {
            Ok(text) => all.push((path, text)),
            // Gerade eben entfernt oder umbenannt.
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(all)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
