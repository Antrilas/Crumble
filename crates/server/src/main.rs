use std::net::SocketAddr;
use std::path::PathBuf;

use protocol::net::{Error, Fingerprint, https_config, server_config};
use protocol::{ChannelKind, identity};
use quinn::Endpoint;
use server::Server;
use server::access::Access;
use server::store::Store;
use tokio::net::TcpListener;

const HELP: &str = "\
server start                  Server starten
server liste                  Konten anzeigen
server freischalten <Name>    Neues oder gesperrtes Konto zulassen
server sperren <Name>         Anmeldung verbieten
server entfernen <Name>       Konto und Geräte einer Person entfernen. Ihre Nachrichten
                              bleiben und gehören danach jedem neuen Konto mit dem Namen.
                              Sperren und Entfernen wirken beim nächsten Verbinden.
server passwort <Name>        Neues zufälliges Passwort vergeben, wenn jemand seines
                              vergessen hat. Alle Geräte der Person sind danach abgemeldet.
server channel                Channels anzeigen
server channel text <Name>    Text-Channel anlegen
server channel voice <Name>   Voice-Channel anlegen
server channel umbenennen <Alt> <Neu>
                              Änderungen sieht jeder beim nächsten Verbinden.

Optionen:
  --daten <Ordner>            Schlüssel, Zugänge, Nachrichten. Standard ./daten
  --adresse <IP:Port>         Für start, Standard 127.0.0.1:47800 (nur dieser Rechner)
  --status <IP:Port>          Für start: Statusseite dort anbieten, mit Anmeldung.
                              Standard ist aus

Umgebung:
  CLAUDECORD_PROXY=<IP>       Reverse-Proxy vor der Statusseite. Nur ihm wird geglaubt, von
                              welcher Adresse eine Anfrage kommt";

fn main() {
    if let Err(e) = run() {
        eprintln!("Fehler: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Error> {
    let mut address: SocketAddr = ([127, 0, 0, 1], 47800).into();
    let mut status = None;
    let mut data = PathBuf::from("daten");
    let mut words = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("Wert für {arg} fehlt"));
        match arg.as_str() {
            "--adresse" => address = value()?.parse()?,
            "--status" => status = Some(value()?.parse()?),
            "--daten" => data = value()?.into(),
            option if option.starts_with("--") => {
                return Err(format!("Unbekannte Option {option}\n\n{HELP}").into());
            }
            _ => words.push(arg),
        }
    }

    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["start"] => start(address, status, data),
        ["liste"] => {
            let access = Access::open(&data)?;
            for account in access.accounts()? {
                let state = match account.active {
                    true => "freigeschaltet",
                    false if account.waiting => "wartet",
                    false => "gesperrt",
                };
                println!("{state:<15} {}", account.name);
            }
            for name in access.without_account()? {
                println!("{:<15} {name}", "ohne Konto");
            }
            Ok(())
        }
        ["freischalten", name] => Access::open(&data)?.set_active(name, true),
        ["sperren", name] => Access::open(&data)?.set_active(name, false),
        ["passwort", name] => {
            println!(
                "Neues Passwort: {}",
                Access::open(&data)?.reset_password(name)?
            );
            Ok(())
        }
        ["entfernen", name] => {
            println!("{} Einträge entfernt", Access::open(&data)?.remove(name)?);
            Ok(())
        }
        ["channel"] => {
            for channel in Store::open(&data)?.channels("")? {
                println!("{:<6} {}", kind_name(channel.kind), channel.name);
            }
            Ok(())
        }
        ["channel", "text", name] => Store::open(&data)?.add_channel(ChannelKind::Text, name),
        ["channel", "voice", name] => Store::open(&data)?.add_channel(ChannelKind::Voice, name),
        ["channel", "umbenennen", old, new] => Store::open(&data)?.rename_channel(old, new),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    }
}

fn kind_name(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Text => "Text",
        ChannelKind::Voice => "Voice",
        // Private Chats zeigt die Verwaltung nie.
        ChannelKind::Direct => "Direkt",
    }
}

#[tokio::main(flavor = "current_thread")]
async fn start(
    address: SocketAddr,
    status: Option<SocketAddr>,
    data: PathBuf,
) -> Result<(), Error> {
    let identity = identity::load_or_create(&data)?;
    let key = Fingerprint::of(&identity.0);
    let tls = https_config((identity.0.clone(), identity.1.clone_key()))?;
    let config = server_config(identity)?;
    let (access, store) = (Access::open(&data)?, Store::open(&data)?);
    let endpoint = Endpoint::server(config, address)?;
    println!(
        "Server läuft auf {}, Schlüssel {key}",
        endpoint.local_addr()?
    );
    let server = Server::new(access, store);
    match std::env::var("CLAUDECORD_PROXY") {
        Ok(proxy) if !proxy.is_empty() => server.trust_proxy(proxy.parse()?),
        _ => {}
    }
    if let Some(address) = status {
        let listener = TcpListener::bind(address).await?;
        println!("Statusseite: https://{}", listener.local_addr()?);
        tokio::spawn(server::status::serve(listener, tls, server.clone()));
    }

    tokio::select! {
        _ = server::serve(endpoint.clone(), server.clone()) => {}
        result = tokio::signal::ctrl_c() => result?,
    }
    endpoint.close(0u32.into(), "Server beendet".as_bytes());
    endpoint.wait_idle().await;
    Ok(())
}
