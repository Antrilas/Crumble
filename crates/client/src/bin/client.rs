//! Konsolen-Client zum Messen und Testen der Sprachübertragung.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use audio::device::{self, Error, Kind};
use audio::mic::{Activation, MicSettings, Noise};
use claudecord_client::engine::{Meter, describe};
use claudecord_client::link::{Server, SignedIn, sign_in};
use claudecord_client::session::{Event, Options, Session};
use claudecord_client::{AudioOptions, BadNetwork, files, loopback};
use protocol::{Channel, ChannelKind, Login, ServerMessage};

const HELP: &str = "\
client geraete                 Mikrofone und Ausgabegeräte anzeigen
client echo [Optionen]         Eigenes Mikrofon über Opus im Kopfhörer hören
client registrieren <Name>     Konto anlegen, es muss dann freigeschaltet werden
client anmelden <Name>         Dieses Gerät anmelden, einmal nötig
client anruf [Optionen]        Über den Server miteinander sprechen

Optionen für anruf:
  --channel <Name>             Voice-Channel, Standard ist der erste
  --schwankung <ms>            Empfangene Pakete zufällig verzögern, Standard 0

Für beide:
  --verlust <Prozent>          Empfangene Pakete zufällig verwerfen, Standard 0
  --mikrofon <Teil des Namens>
  --ausgabe <Teil des Namens>
  --bitrate <kbit/s>           Standard 64
  --immer                      Durchgehend senden statt nur beim Sprechen
  --roh                        Rauschfilter und Pegelanpassung aus
  --sekunden <n>               Nach n Sekunden beenden, sonst Strg+C
  --stumm                      Alles berechnen, aber nur Stille ausgeben

Das Passwort wird bei registrieren und anmelden von der Eingabe gelesen.
  --server <Host>              Standard ist der zuletzt benutzte. Auch Host:Port/Schlüssel

Für registrieren, anmelden und anruf:
  --daten <Ordner>             Ablage für den Geräteschlüssel, Standard ist der Ordner der EXE";

fn main() {
    let mut args = std::env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("geraete") => list_devices(),
        Some("echo") => echo(args),
        Some("registrieren") => anmelden(args, true),
        Some("anmelden") => anmelden(args, false),
        Some("anruf") => anruf(args),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("Fehler: {e}");
        std::process::exit(1);
    }
}

fn list_devices() -> Result<(), Error> {
    for (title, kind) in [("Mikrofone", Kind::Input), ("Ausgabegeräte", Kind::Output)] {
        println!("{title}:");
        for (name, default) in device::list(kind)? {
            println!("  {} {name}", if default { "*" } else { " " });
        }
    }
    Ok(())
}

fn echo(args: impl Iterator<Item = String>) -> Result<(), Error> {
    let mut loss = 0;
    let (audio, mic, seconds) = parse(args, |arg, value| {
        match arg {
            "--verlust" => loss = number(&value()?, 0, 100)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    loopback::run(audio, Arc::new(Mutex::new(mic)), seconds, loss)
}

fn anmelden(mut args: impl Iterator<Item = String>, register: bool) -> Result<(), Error> {
    let name = args.next().ok_or("Der Name fehlt")?;
    let (mut data, mut server) = (files::default_folder()?, None::<Server>);
    while let Some(arg) = args.next() {
        let value = args.next().ok_or("Wert fehlt")?;
        match arg.as_str() {
            "--daten" => data = value.into(),
            "--server" => server = Some(value.parse()?),
            _ => return Err(HELP.into()),
        }
    }
    println!("Passwort (wird beim Tippen angezeigt):");
    let mut password = String::new();
    std::io::stdin().read_line(&mut password)?;
    let login = Login {
        name,
        password: password.trim_end_matches(['\r', '\n']).to_owned(),
        register,
    };
    let server = server.or_else(|| Server::last(&data));
    let server = server.ok_or("Der Server fehlt, siehe --server")?;
    match sign_in(server, &data, login)? {
        SignedIn::Yes => println!("Dieses Gerät ist angemeldet."),
        SignedIn::Pending(note) => println!("{note}."),
    }
    Ok(())
}

fn anruf(args: impl Iterator<Item = String>) -> Result<(), Error> {
    let (mut data, mut wanted) = (files::default_folder()?, None);
    let mut bad_network = BadNetwork::default();
    let (audio, mic, seconds) = parse(args, |arg, value| {
        match arg {
            "--daten" => data = value()?.into(),
            "--verlust" => bad_network.loss_percent = number(&value()?, 0, 100)?,
            "--schwankung" => bad_network.jitter_ms = number(&value()?, 0, 1000)?,
            "--channel" => wanted = Some(value()?),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    let server = Server::load(&data)?;
    let server = server.ok_or("Noch nicht angemeldet. Zuerst: client anmelden <Name>")?;
    let (events_in, events) = mpsc::channel();
    let options = Options {
        data,
        audio,
        mic,
        volumes: HashMap::new(),
        output_muted: false,
        bad_network,
    };
    let session = Session::start(server, options, move |event| {
        let _ = events_in.send(event);
    })?;

    let (meter, mut names) = (Meter::new(), HashMap::new());
    let result = loop {
        thread::sleep(Duration::from_secs(1));
        let mut ended = None;
        for event in events.try_iter() {
            match event {
                Event::Message(ServerMessage::Welcome {
                    name,
                    channels,
                    peers,
                    ..
                }) => {
                    let voice = |c: &&Channel| {
                        c.kind == ChannelKind::Voice && wanted.as_ref().is_none_or(|w| *w == c.name)
                    };
                    match channels.iter().find(voice) {
                        Some(channel) => {
                            println!("Verbunden als {name}, Channel {}", channel.name);
                            session.set_voice(Some(channel.id));
                        }
                        None => ended = Some(Err("Diesen Voice-Channel gibt es nicht".into())),
                    }
                    names = peers.into_iter().map(|p| (p.id, p.name)).collect();
                }
                Event::Message(ServerMessage::Peer(peer)) => {
                    names.insert(peer.id, peer.name);
                }
                Event::Offline(f) if f.is_final() => ended = Some(Err(f.reason.into())),
                Event::Offline(f) => println!("{}, neuer Versuch folgt", f.reason),
                Event::VoiceFailed(e) => ended = Some(Err(e.into())),
                Event::Joining(_)
                | Event::Message(_)
                | Event::Upload(..)
                | Event::Loaded(..)
                | Event::Saved(..) => {}
            }
        }
        if let Some(call) = &*session.call() {
            let ping = session.ping().unwrap_or_default().as_secs_f64() * 1000.0;
            let own = call.engine().describe(&meter);
            println!("{} | Ping {ping:.1} ms | {own}", meter.elapsed());
            for (id, stats, loss) in call.speakers() {
                let name = names.get(&id).map_or("?", String::as_str);
                println!("       {name:<12} {}", describe(stats, loss));
            }
        }
        if let Some(result) = ended {
            break result;
        }
        if meter.is_over(seconds) || !session.is_running() {
            break Ok(());
        }
    };
    session.close();
    result
}

fn number(text: &str, min: u32, max: u32) -> Result<u32, Error> {
    match text.parse() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(format!("\"{text}\" muss eine Zahl von {min} bis {max} sein").into()),
    }
}

type Value<'a> = &'a mut dyn FnMut() -> Result<String, Error>;

/// Liest die gemeinsamen Optionen. `other` bekommt die übrigen und liefert `false`, wenn es
/// sie auch nicht kennt.
fn parse(
    mut args: impl Iterator<Item = String>,
    mut other: impl FnMut(&str, Value) -> Result<bool, Error>,
) -> Result<(AudioOptions, MicSettings, Option<u32>), Error> {
    let (mut o, mut mic, mut seconds) = (AudioOptions::default(), MicSettings::default(), None);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("Wert für {arg} fehlt").into())
        };
        match arg.as_str() {
            "--mikrofon" => o.input = Some(value()?),
            "--ausgabe" => o.output = Some(value()?),
            "--bitrate" => o.bitrate_kbps = number(&value()?, 6, 256)?,
            "--sekunden" => seconds = Some(number(&value()?, 1, 86_400)?),
            "--stumm" => o.silent = true,
            "--immer" => mic.activation = Activation::Always,
            "--roh" => (mic.noise, mic.auto_gain) = (Noise::Off, false),
            _ => {
                if !other(&arg, &mut value)? {
                    return Err(format!("Unbekannte Option {arg}\n\n{HELP}").into());
                }
            }
        }
    }
    Ok((o, mic, seconds))
}
