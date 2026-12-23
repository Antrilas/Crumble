//! Textchat: Verteilen, Verlauf, Bearbeiten, Lesestand.

mod common;

use common::{Client, TempDir, TestServer, copy};
use protocol::look::{Look, Topping};
use protocol::net::{read_message, write_message};
use protocol::{
    Channel, ChannelKind, ClientMessage, File, FileId, FileRequest, MAX_FILE, MAX_TEXT, Message,
    MessageId, ServerMessage, identity,
};
use server::store::Store;

const GENERAL: u16 = 1;

fn post(key: i64, text: &str) -> ClientMessage {
    ClientMessage::Post {
        channel: GENERAL,
        key,
        text: text.into(),
        files: Vec::new(),
    }
}

impl Client {
    async fn posted(&mut self) -> (i64, Message) {
        match self.next().await {
            ServerMessage::Posted { key, message } => (key, message),
            other => panic!("unerwartet: {other:?}"),
        }
    }

    async fn history(&mut self, before: Option<MessageId>) -> (Vec<Message>, bool) {
        let channel = GENERAL;
        self.send(ClientMessage::History { channel, before }).await;
        match self.next().await {
            ServerMessage::History { messages, more, .. } => (messages, more),
            other => panic!("unerwartet: {other:?}"),
        }
    }
}

#[tokio::test]
async fn messages_reach_everyone_and_are_kept() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    anna.next().await; // Ben ist da

    anna.send(post(7, "  Hallo\nBen 👋 ")).await;
    let (key, message) = ben.posted().await;
    assert_eq!((key, &message.text[..]), (7, "Hallo\nBen 👋"));
    assert_eq!((&message.author[..], message.edited), ("Anna", false));
    assert_eq!(anna.posted().await, (7, message.clone()));

    // Nach einem Netzabbruch erneut gesendet: bestätigt, aber nicht doppelt.
    anna.send(post(7, "Hallo\nBen 👋")).await;
    assert_eq!(anna.posted().await, (7, message.clone()));
    // Derselbe Schlüssel von jemand anderem ist eine andere Nachricht.
    ben.send(post(7, "Hi")).await;
    let (_, hi) = ben.posted().await;
    assert!(hi.id > message.id);
    assert_eq!(ben.history(None).await, (vec![message, hi], false));
}

#[tokio::test]
async fn cookies_are_shown_to_everyone_and_kept() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    let colors = [1, 13];
    let mut look = Look {
        shape: 4,
        dough: 17,
        toppings: vec![Topping { kind: 14, colors }],
    };
    anna.send(ClientMessage::Look(look.clone())).await;
    let shown = (String::from("Anna"), look.clone());
    match ben.next().await {
        ServerMessage::Look { name, look } => assert_eq!((name, look), shown),
        other => panic!("unerwartet: {other:?}"),
    }
    assert_eq!(server.join("Chris").await.looks, [shown]);
    // Jedes Topping nur einmal.
    look.toppings.push(look.toppings[0]);
    anna.send(ClientMessage::Look(look)).await;
    assert!(anna.is_refused().await);
}

#[tokio::test]
async fn direct_chats_stay_between_two_people() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    let mut chris = server.join("Chris").await;
    assert_eq!(chris.people, ["Anna", "Ben", "Chris"]);
    for _ in 0..2 {
        anna.next().await; // Ben und Chris sind da
    }
    ben.next().await;

    let open = |name: &str| ClientMessage::Direct { name: name.into() };
    let channel = |message| match message {
        ServerMessage::Channel(c) => {
            assert_eq!(c.kind, ChannelKind::Direct);
            (c.id, c.name)
        }
        other => panic!("unerwartet: {other:?}"),
    };
    // Mit sich selbst oder Unbekannten geht es nicht.
    anna.send(open("Anna")).await;
    anna.send(open("Niemand")).await;
    anna.send(open("ben")).await;
    let (id, name) = channel(anna.next().await);
    assert_eq!(name, "Ben");
    assert_eq!(channel(ben.next().await), (id, "Anna".into()));
    // Von der anderen Seite ist es derselbe.
    ben.send(open("Anna")).await;
    assert_eq!(channel(ben.next().await), (id, "Anna".into()));

    let secret = |key| ClientMessage::Post {
        channel: id,
        key,
        text: "geheim".into(),
        files: Vec::new(),
    };
    anna.send(secret(1)).await;
    let message = anna.posted().await.1;
    assert_eq!(ben.posted().await.1, message);
    let edit = ClientMessage::Edit {
        id: message.id,
        text: "neu".into(),
    };
    anna.send(edit).await;
    assert!(matches!(ben.next().await, ServerMessage::Edited(_)));
    anna.send(ClientMessage::Delete { id: message.id }).await;
    assert!(matches!(ben.next().await, ServerMessage::Deleted { .. }));

    // Chris hat von alldem nichts mitbekommen und kommt auch nicht heran.
    assert_eq!(chris.history(None).await, (vec![], false));
    let names = |c: &Client| {
        c.channels
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    };
    let forbidden = [
        secret(2),
        ClientMessage::History {
            channel: id,
            before: None,
        },
        ClientMessage::Read {
            channel: id,
            up_to: 1,
        },
        ClientMessage::Voice { channel: Some(id) },
    ];
    for request in forbidden {
        let mut chris = server.join("Chris").await;
        assert!(chris.channels.iter().all(|c| c.id != id));
        chris.send(request.clone()).await;
        assert!(chris.is_refused().await, "{request:?}");
    }
    let anna = server.join("Anna").await;
    assert!(names(&anna).contains(&"Ben".into()));
}

#[tokio::test]
async fn only_the_author_changes_messages() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    anna.next().await;
    anna.send(post(1, "Halo")).await;
    let id = anna.posted().await.1.id;
    ben.posted().await;

    let edit = |text: &str| ClientMessage::Edit {
        id,
        text: text.into(),
    };
    ben.send(edit("gefälscht")).await;
    ben.send(ClientMessage::Delete { id }).await;
    assert_eq!(ben.history(None).await.0[0].text, "Halo");

    anna.send(edit("Hallo")).await;
    match ben.next().await {
        ServerMessage::Edited(m) => assert_eq!((&m.text[..], m.edited), ("Hallo", true)),
        other => panic!("unerwartet: {other:?}"),
    }
    anna.send(ClientMessage::Delete { id }).await;
    let deleted = ServerMessage::Deleted {
        channel: GENERAL,
        id,
    };
    assert_eq!(ben.next().await, deleted);
    assert_eq!(ben.history(None).await, (vec![], false));
}

#[tokio::test]
async fn read_position_survives_reconnecting() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let device = identity::generate().unwrap();
    server.admit("Ben", &device);
    let mut ben = server
        .hello(server.address, copy(&device), None)
        .await
        .unwrap();
    let general = |c: &Client| -> (MessageId, MessageId) {
        let is_general = |c: &&Channel| c.id == GENERAL && c.kind == ChannelKind::Text;
        let channel = c.channels.iter().find(is_general).unwrap();
        (channel.latest, channel.read)
    };
    assert_eq!(general(&ben), (0, 0));
    anna.next().await;
    for key in 1..=2 {
        anna.send(post(key, "x")).await;
    }
    let first = ben.posted().await.1.id;
    let second = ben.posted().await.1.id;
    for up_to in [first, 0] {
        let channel = GENERAL;
        ben.send(ClientMessage::Read { channel, up_to }).await;
    }
    ben.history(None).await; // Damit ist auch das Vorige verarbeitet.
    let ben = server.hello(server.address, device, None).await.unwrap();
    assert_eq!(general(&ben), (second, first));
}

#[tokio::test]
async fn invalid_requests_end_the_connection() {
    let server = TestServer::start();
    let bad = [
        post(1, " \n "),
        post(1, &"x".repeat(MAX_TEXT + 1)),
        ClientMessage::Post {
            channel: 2, // ein Voice-Channel
            key: 1,
            text: "x".into(),
            files: Vec::new(),
        },
        ClientMessage::Voice { channel: Some(1) },
        ClientMessage::Voice { channel: Some(99) },
        ClientMessage::Hello { login: None },
    ];
    for request in bad {
        let mut anna = server.join("Anna").await;
        anna.send(request.clone()).await;
        assert!(anna.is_refused().await, "{request:?}");
    }
}

#[test]
fn history_comes_in_pages() {
    let dir = TempDir::new();
    let mut store = Store::open(&dir.0).unwrap();
    let mut add = |key, text: &str| {
        store
            .post(GENERAL, "Anna", key, text, &[])
            .unwrap()
            .unwrap()
            .id
    };
    let mut ids: Vec<_> = (0..120).map(|n| add(n, "kurz")).collect();
    ids.extend((120..140).map(|n| add(n, &"ä".repeat(MAX_TEXT / 2))));

    let (mut found, mut before) = (Vec::new(), None);
    loop {
        let (messages, more) = store.history(GENERAL, before).unwrap();
        let size: usize = messages.iter().map(|m| m.text.len() + 100).sum();
        assert!(size < 60_000, "{size}");
        before = Some(messages[0].id);
        found.splice(0..0, messages.iter().map(|m| m.id));
        if !more {
            break;
        }
    }
    assert_eq!(found, ids);
}

#[test]
fn channels_can_be_managed_while_running() {
    let dir = TempDir::new();
    let (running, tool) = (Store::open(&dir.0).unwrap(), Store::open(&dir.0).unwrap());
    tool.add_channel(ChannelKind::Text, " Spiele ").unwrap();
    assert!(tool.add_channel(ChannelKind::Voice, "Spiele").is_err());
    assert!(tool.add_channel(ChannelKind::Text, "").is_err());
    tool.rename_channel("The Well", "Runde").unwrap();
    assert!(tool.rename_channel("Runde", "Spiele").is_err());
    assert!(tool.rename_channel("gibt es nicht", "x").is_err());
    let names: Vec<_> = running.channels("").unwrap();
    let names: Vec<_> = names.iter().map(|c| &c.name[..]).collect();
    assert_eq!(
        names,
        ["general", "Runde", "The Spring", "The Source", "Spiele"]
    );
}

impl Client {
    async fn upload(&self, name: &str, size: u64, data: &[u8]) -> Result<File, String> {
        let (mut send, mut receive) = self.connection.open_bi().await.unwrap();
        let name = name.into();
        let request = FileRequest::Upload { name, size };
        write_message(&mut send, &request).await.unwrap();
        // Der Server darf schon vorher ablehnen.
        let _ = send.write_all(data).await;
        let _ = send.finish();
        read_message(&mut receive).await.unwrap()
    }

    async fn download(&self, id: FileId, preview: bool) -> Result<Vec<u8>, String> {
        let (mut send, mut receive) = self.connection.open_bi().await.unwrap();
        let request = FileRequest::Download { id, preview };
        write_message(&mut send, &request).await.unwrap();
        let size: Result<u64, String> = read_message(&mut receive).await.unwrap();
        let data = receive.read_to_end(MAX_FILE as usize).await.unwrap();
        assert!(size.as_ref().is_ok_and(|n| *n == data.len() as u64) || size.is_err());
        size.map(|_| data)
    }
}

#[tokio::test]
async fn files_belong_to_their_message() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    anna.next().await; // Ben ist da

    let data: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let file = anna.upload("../a.bin", 300_000, &data).await.unwrap();
    assert_eq!(
        (&file.name[..], file.size, file.picture),
        ("a.bin", 300_000, None)
    );
    // Vor der Nachricht sieht sie nur, wer sie hochgeladen hat.
    assert!(ben.download(file.id, false).await.is_err());
    assert_eq!(anna.download(file.id, true).await.unwrap(), data);

    let attach = |key, channel| ClientMessage::Post {
        channel,
        key,
        text: String::new(),
        files: vec![file.id],
    };
    // Fremde Dateien lassen sich nicht anhängen.
    ben.send(attach(1, GENERAL)).await;
    assert!(ben.posted().await.1.files.is_empty());
    anna.posted().await;
    anna.send(attach(1, GENERAL)).await;
    let (_, message) = ben.posted().await;
    assert_eq!(message.files, std::slice::from_ref(&file));
    assert_eq!(ben.history(None).await.0.last(), Some(&message));
    assert_eq!(ben.download(file.id, false).await.unwrap(), data);

    let stored = server.dir.0.join("dateien").join(file.id.to_string());
    assert!(stored.exists());
    let id = message.id;
    anna.send(ClientMessage::Delete { id }).await;
    ben.next().await;
    assert!(ben.download(file.id, false).await.is_err());
    assert!(!stored.exists());

    assert!(anna.upload("a", MAX_FILE + 1, &data).await.is_err());
    assert!(anna.upload("a", 10, &data).await.is_err());
    assert!(anna.upload("a", 300_001, &data).await.is_err());
    // Von den abgelehnten bleibt nichts liegen.
    let left = std::fs::read_dir(server.dir.0.join("dateien")).unwrap();
    assert_eq!(left.count(), 0);
}

#[tokio::test]
async fn files_in_direct_chats_are_private() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let ben = server.join("Ben").await;
    let carl = server.join("Carl").await;
    let file = anna.upload("a.txt", 2, b"hi").await.unwrap();
    // Testgeräte haben kein Konto, darum direkt über die Datenbank.
    let (chat, _) = Store::open(&server.dir.0)
        .unwrap()
        .direct("Anna", "Ben")
        .unwrap();
    anna.send(ClientMessage::Post {
        channel: chat.id,
        key: 1,
        text: "for you".into(),
        files: vec![file.id],
    })
    .await;
    while !matches!(anna.next().await, ServerMessage::Posted { .. }) {}
    assert_eq!(ben.download(file.id, false).await.unwrap(), b"hi");
    assert!(carl.download(file.id, false).await.is_err());
}

#[tokio::test]
async fn uploads_leave_space_on_the_server() {
    use std::sync::atomic::Ordering::Relaxed;

    let server = TestServer::start();
    let anna = server.join("Anna").await;
    let usual = server.server.min_free.swap(u64::MAX / 2, Relaxed);
    let reason = anna.upload("a.txt", 2, b"hi").await.unwrap_err();
    assert!(reason.contains("not enough storage"), "{reason}");
    // Abgelehntes hält keinen Platz belegt.
    server.server.min_free.store(usual, Relaxed);
    anna.upload("a.txt", 2, b"hi").await.unwrap();
}
