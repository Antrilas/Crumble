//! Textchat: Verteilen, Verlauf, Bearbeiten, Lesestand.

mod common;

use common::{Client, TempDir, TestServer, copy};
use protocol::look::{Look, Topping};
use protocol::{
    Channel, ChannelKind, ClientMessage, MAX_TEXT, Message, MessageId, ServerMessage, identity,
};
use server::store::Store;

const GENERAL: u16 = 1;

fn post(key: i64, text: &str) -> ClientMessage {
    ClientMessage::Post {
        channel: GENERAL,
        key,
        text: text.into(),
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
    let mut add = |key, text: &str| store.post(GENERAL, "Anna", key, text).unwrap().unwrap().id;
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
