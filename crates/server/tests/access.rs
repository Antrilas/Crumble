//! Wer hineinkommt und wer nicht.

mod common;

use common::{Client, TempDir, TestServer, copy};
use protocol::identity::{self, Identity};
use protocol::net::{Error, Fingerprint};
use protocol::{ClientMessage, Login, PasswordChange, ServerMessage, closed};
use quinn::ConnectionError;
use server::access::Access;

const PASSWORD: &str = "korrektes Pferd";

fn login(name: &str, password: &str, register: bool) -> Option<Login> {
    Some(Login {
        name: name.into(),
        password: password.into(),
        register,
    })
}

fn device() -> (Identity, Fingerprint) {
    let identity = identity::generate().unwrap();
    let fingerprint = Fingerprint::of(&identity.0);
    (identity, fingerprint)
}

/// Code und Grund, mit denen der Server ablehnt.
fn refusal(result: Result<Client, Error>) -> (u64, String) {
    let error = result.err().expect("wurde zugelassen");
    // Je nach Zeitpunkt meldet es das Lesen vom Stream oder die Verbindung.
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&*error);
    while let Some(e) = cause {
        if let Some(ConnectionError::ApplicationClosed(c)) = e.downcast_ref() {
            let reason = String::from_utf8(c.reason.to_vec()).unwrap();
            return (c.error_code.into_inner(), reason);
        }
        cause = e.source();
    }
    panic!("anderer Fehler: {error:?}");
}

#[tokio::test]
async fn new_accounts_must_be_admitted_first() {
    let server = TestServer::start();
    // Auf einem leeren Server ist das erste Konto sofort frei, es schaltet die anderen frei.
    let first = server.hello(server.address, device().0, login("Chef", PASSWORD, true));
    assert_eq!(first.await.unwrap().name, "Chef");
    let (anna, _) = device();
    let hello = |login| server.hello(server.address, copy(&anna), login);

    let registered = hello(login(" Anna ", PASSWORD, true)).await;
    assert_eq!(refusal(registered).0, closed::PENDING as u64);
    let early = hello(login("Anna", PASSWORD, false)).await;
    assert_eq!(refusal(early).0, closed::PENDING as u64);
    assert_eq!(refusal(hello(None).await).0, closed::SIGNED_OUT as u64);

    server.access.set_active("anna", true).unwrap();
    // Freischalten allein genügt nicht, das Passwort muss stimmen.
    let (code, reason) = refusal(hello(login("Anna", "falsches Pferd", false)).await);
    assert_eq!(code, closed::REFUSED as u64);
    assert!(reason.contains("Wrong"), "{reason}");
    assert_eq!(refusal(hello(None).await).0, closed::SIGNED_OUT as u64);

    let client = hello(login("ANNA", PASSWORD, false)).await.unwrap();
    assert_eq!(client.name, "Anna");
    // Danach genügt der Geräteschlüssel.
    assert_eq!(hello(None).await.unwrap().name, "Anna");
}

#[tokio::test]
async fn signing_out_and_blocking_end_access() {
    let server = TestServer::start();
    let (anna, print) = device();
    let hello = |login| server.hello(server.address, copy(&anna), login);
    server.access.register(print, "Anna", PASSWORD).unwrap();
    server.access.set_active("Anna", true).unwrap();
    let mut client = hello(login("Anna", PASSWORD, false)).await.unwrap();
    client.send(ClientMessage::SignOut).await;
    assert!(client.is_refused().await);
    assert_eq!(refusal(hello(None).await).0, closed::SIGNED_OUT as u64);

    hello(login("Anna", PASSWORD, false)).await.unwrap();
    server.access.set_active("Anna", false).unwrap();
    let (_, reason) = refusal(hello(None).await);
    assert!(reason.contains("blocked"), "{reason}");
    let (_, reason) = refusal(hello(login("Anna", PASSWORD, false)).await);
    assert!(reason.contains("blocked"), "{reason}");
    // Gesperrt ist nicht neu, die Statusseite schaltet es nicht wieder frei.
    assert!(server.access.admit_waiting("Anna").is_err());
    assert_eq!(server.access.remove("Anna").unwrap(), 2);
}

#[tokio::test]
async fn new_password_signs_out_everywhere_else() {
    const NEW: &str = "noch besseres Pferd";
    let server = TestServer::start();
    let ((anna, print), (laptop, _)) = (device(), device());
    server.access.register(print, "Anna", PASSWORD).unwrap();
    server.access.set_active("Anna", true).unwrap();
    let hello = |device, login| server.hello(server.address, copy(device), login);
    let mut other = hello(&laptop, login("Anna", PASSWORD, false))
        .await
        .unwrap();
    let mut client = hello(&anna, login("Anna", PASSWORD, false)).await.unwrap();

    let mut change = async |old: &str, new: &str| {
        let (old, new) = (old.into(), new.into());
        let change = PasswordChange { old, new };
        client.send(ClientMessage::ChangePassword(change)).await;
        loop {
            if let ServerMessage::PasswordChanged(error) = client.next().await {
                return error;
            }
        }
    };
    assert!(
        change("falsches Pferd", NEW)
            .await
            .unwrap()
            .contains("wrong")
    );
    assert!(change(PASSWORD, "kurz").await.unwrap().contains("at least"));
    assert_eq!(change(PASSWORD, NEW).await, None);

    assert!(other.is_refused().await);
    let refused = hello(&laptop, None).await;
    assert_eq!(refusal(refused).0, closed::SIGNED_OUT as u64);
    assert!(
        hello(&laptop, login("Anna", PASSWORD, false))
            .await
            .is_err()
    );
    hello(&laptop, login("Anna", NEW, false)).await.unwrap();
    // Das Gerät, von dem die Änderung kam, bleibt angemeldet.
    hello(&anna, None).await.unwrap();
}

#[tokio::test]
async fn guessing_passwords_is_limited() {
    let server = TestServer::start();
    let (anna, print) = device();
    server.access.register(print, "Anna", PASSWORD).unwrap();
    server.access.set_active("Anna", true).unwrap();
    // Tippfehler im Namen, neue Konten und das Warten auf die Freischaltung zählen nicht.
    let (ben, _) = device();
    let hello = |login| server.hello(server.address, copy(&ben), login);
    for _ in 0..51 {
        let (_, reason) = refusal(hello(login("ben@x", PASSWORD, true)).await);
        assert!(reason.contains("may only"), "{reason}");
    }
    for register in [true, false, false] {
        let (code, _) = refusal(hello(login("Benno", PASSWORD, register)).await);
        assert_eq!(code, closed::PENDING as u64);
    }
    for n in 0..51 {
        let guess = login("Anna", "geraten geraten", false);
        let result = server.hello(server.address, copy(&anna), guess).await;
        let (_, reason) = refusal(result);
        assert_eq!(reason.contains("Too many"), n == 50, "{n}: {reason}");
    }
    // Schon angemeldete Geräte betrifft das nicht.
    server.join("Ben").await;
}

#[test]
fn names_are_unique_and_passwords_not_stored() {
    let dir = TempDir::new();
    let access = Access::open(&dir.0).unwrap();
    let ((_, a), (_, b)) = (device(), device());
    assert!(access.register(b, "Chef", PASSWORD).unwrap());
    assert!(!access.register(a, "Änne", PASSWORD).unwrap());
    assert!(access.register(b, "änne ", PASSWORD).is_err());
    for name in ["", "  ", "a\nb", "Än\u{200b}ne", "<b>", &"x".repeat(33)] {
        assert!(access.register(b, name, PASSWORD).is_err(), "{name:?}");
    }
    for password in ["", "kurz", &"x".repeat(300)] {
        assert!(access.register(b, "Ben", password).is_err());
    }
    for file in std::fs::read_dir(dir.0.join("konten")).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!text.contains(PASSWORD));
    }
    // Fremde können die Liste nicht beliebig füllen.
    let added = (0..30).filter(|n| access.register(b, &format!("Bot {n}"), PASSWORD).is_ok());
    assert_eq!(added.count(), 19);
    assert_eq!(access.remove("Änne").unwrap(), 1);
    assert!(!access.waiting().unwrap().contains(&"Änne".into()));
}

#[test]
fn devices_from_before_accounts_keep_their_name() {
    let dir = TempDir::new();
    let access = Access::open(&dir.0).unwrap();
    let ((_, own), (_, stranger)) = (device(), device());
    std::fs::write(dir.0.join("geraete").join(own.to_string()), "Phi").unwrap();
    assert_eq!(access.login(own).unwrap(), "Phi");
    assert_eq!(access.without_account().unwrap(), ["Phi"]);
    assert!(access.register(stranger, "phi", PASSWORD).is_err());
    // Ohne Konto wäre Abmelden endgültig.
    access.sign_out(own).unwrap();
    assert_eq!(access.login(own).unwrap(), "Phi");
    assert!(access.register(own, "phi", PASSWORD).unwrap());
    assert_eq!(access.sign_in(stranger, "phi", PASSWORD).unwrap(), "Phi");
}

#[test]
fn identity_survives_restart() {
    let dir = TempDir::new();
    let first = identity::load_or_create(&dir.0).unwrap();
    assert_eq!(first.0, identity::load_or_create(&dir.0).unwrap().0);
    // Fehlt nur eine der Dateien, darf nichts überschrieben werden.
    std::fs::remove_file(dir.0.join("zertifikat.der")).unwrap();
    assert!(identity::load_or_create(&dir.0).is_err());
}

#[tokio::test]
async fn strangers_cannot_take_all_places() {
    let server = TestServer::start();
    let mut endpoint = quinn::Endpoint::client(common::LOCAL.into()).unwrap();
    let config = protocol::net::client_config(Some(server.fingerprint), device().0).unwrap();
    endpoint.set_default_client_config(config);
    let mut open = Vec::new();
    for n in 0..8 {
        let connecting = endpoint.connect(server.address, protocol::net::SERVER_NAME);
        let connection = connecting.unwrap().await;
        assert_eq!(connection.is_ok(), n < 6, "{n}");
        open.extend(connection);
    }
    // Nach der Frist ist wieder Platz.
    tokio::time::sleep(std::time::Duration::from_millis(5300)).await;
    server.join("Ben").await;
}

#[test]
fn a_new_password_can_be_assigned() {
    let dir = TempDir::new();
    let access = Access::open(&dir.0).unwrap();
    let (_, own) = device();
    access.register(own, "Anna", PASSWORD).unwrap();
    access.sign_in(own, "Anna", PASSWORD).unwrap();
    let password = access.reset_password("anna").unwrap();
    assert!(access.login(own).is_err());
    assert!(access.sign_in(own, "Anna", PASSWORD).is_err());
    assert_eq!(access.sign_in(own, "Anna", &password).unwrap(), "Anna");
    assert!(access.reset_password("Ben").is_err());
}
