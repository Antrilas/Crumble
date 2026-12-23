//! Weiterleitung über echte QUIC-Verbindungen.

mod common;

use std::time::Duration;

use common::{Client, LOCAL, TestServer, copy};
use protocol::net::{SERVER_NAME, client_config};
use protocol::voice::Voice;
use protocol::{ClientMessage, Peer, PeerId, ServerMessage, identity};
use quinn::Endpoint;
use tokio::time::timeout;

impl Client {
    fn speak(&self, seq: u32) {
        // Der Server darf der Angabe des Clients nicht glauben.
        let voice = Voice {
            speaker: 999,
            ..said(0, seq)
        };
        self.connection
            .send_datagram(voice.to_vec().into())
            .unwrap();
    }

    async fn hear(&self) -> Option<Vec<u8>> {
        let datagram = timeout(Duration::from_millis(300), self.connection.read_datagram());
        Some(datagram.await.ok()?.unwrap().to_vec())
    }
}

fn said(speaker: PeerId, seq: u32) -> Voice<'static> {
    Voice {
        speaker,
        seq,
        count: seq,
        age: 5,
        held: 0,
        previous: [b"ab", b"f"],
        current: b"cde",
    }
}

#[tokio::test]
async fn voice_reaches_only_the_others_in_the_channel() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    let mut cem = server.join("Cem").await;
    let dora = server.join("Dora").await;
    assert_eq!(dora.peers.len(), 4);
    for client in [&mut anna, &mut ben, &mut cem] {
        client.enter_voice(2).await;
    }

    anna.speak(42);
    let expected = Some(said(anna.id, 42).to_vec());
    let (b, c, d, a) = tokio::join!(ben.hear(), cem.hear(), dora.hear(), anna.hear());
    assert_eq!((&b, &c), (&expected, &expected));
    assert_eq!((a, d), (None, None));
    // Wer nicht im Channel ist, wird auch nicht gehört.
    dora.speak(1);
    assert_eq!(anna.hear().await, None);

    // Nach dem Verlassen ist Ruhe.
    ben.send(ClientMessage::Voice { channel: None }).await;
    let gone = Peer {
        id: ben.id,
        name: "Ben".into(),
        voice: None,
    };
    while anna.next().await != ServerMessage::Peer(gone.clone()) {}
    anna.speak(43);
    let (b, c) = tokio::join!(ben.hear(), cem.hear());
    assert!(b.is_none() && c.is_some());

    cem.connection.close(0u32.into(), b"");
    assert_eq!(anna.next().await, ServerMessage::Left { id: cem.id });
}

#[tokio::test]
async fn wrong_fingerprint_is_refused() {
    let (server, other) = (TestServer::start(), TestServer::start());
    let mut endpoint = Endpoint::client(LOCAL.into()).unwrap();
    let device = identity::generate().unwrap();
    endpoint.set_default_client_config(client_config(Some(other.fingerprint), device).unwrap());
    let connecting = endpoint.connect(server.address, SERVER_NAME).unwrap();
    assert!(connecting.await.is_err());
}

#[tokio::test]
async fn reconnecting_device_replaces_old_connection() {
    let server = TestServer::start();
    let mut anna = server.join("Anna").await;
    let device = identity::generate().unwrap();
    server.admit("Ben", &device);
    let old = server.hello(server.address, copy(&device), None);
    let mut old = old.await.unwrap();
    let new = server.hello(server.address, device, None).await.unwrap();
    let here = |c: &Client| {
        ServerMessage::Peer(Peer {
            id: c.id,
            name: "Ben".into(),
            voice: None,
        })
    };
    assert_eq!(anna.next().await, here(&old));
    assert_eq!(anna.next().await, ServerMessage::Left { id: old.id });
    assert_eq!(anna.next().await, here(&new));
    assert!(old.is_refused().await);
}
