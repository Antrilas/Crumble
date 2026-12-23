//! Sprache über eine schlechte Leitung: echte UDP-Pakete, die unterwegs verloren gehen und
//! unterschiedlich lange brauchen.

mod common;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{LOCAL, TestServer};
use protocol::voice::Voice;
use tokio::net::UdpSocket;

const LOSS_PERCENT: u32 = 5;
const DELAY_MS: u32 = 100;
const JITTER_MS: u32 = 30;

/// Leitet zwischen einem Client und dem Server weiter.
async fn bad_line(server: SocketAddr, mut random: u32) -> SocketAddr {
    let outside = Arc::new(UdpSocket::bind(LOCAL).await.unwrap());
    let inside = Arc::new(UdpSocket::bind(LOCAL).await.unwrap());
    let address = outside.local_addr().unwrap();
    tokio::spawn(async move {
        let mut client = None;
        let (mut a, mut b) = ([0; 2048], [0; 2048]);
        loop {
            let (data, socket, to) = tokio::select! {
                Ok((n, from)) = outside.recv_from(&mut a) => {
                    client = Some(from);
                    (a[..n].to_vec(), inside.clone(), server)
                }
                Ok((n, _)) = inside.recv_from(&mut b) => {
                    (b[..n].to_vec(), outside.clone(), client.unwrap())
                }
            };
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            if random % 100 < LOSS_PERCENT {
                continue;
            }
            let delay = DELAY_MS + random / 100 % JITTER_MS;
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay as u64)).await;
                let _ = socket.send_to(&data, to).await;
            });
        }
    });
    address
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_is_not_throttled_by_losses() {
    const PACKETS: u32 = 1200; // 12 Sekunden
    let server = TestServer::start();
    let line = bad_line(server.address, 1234).await;
    let mut from = server.join_via(line, "Anna").await;
    from.enter_voice(2).await;
    let line = bad_line(server.address, 98765).await;
    let mut to = server.join_via(line, "Ben").await;
    to.enter_voice(2).await;

    let start = Instant::now();
    let sender = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        for seq in 0..PACKETS {
            tick.tick().await;
            // Größe wie bei 64 kbit/s, vorn steht die Sendezeit.
            let mut current = [0; 80];
            current[..8].copy_from_slice(&(start.elapsed().as_micros() as u64).to_le_bytes());
            let voice = Voice {
                speaker: 0,
                seq,
                count: seq,
                age: 0,
                held: 0,
                previous: [&[0; 80]; 2],
                current: &current,
            };
            from.connection
                .send_datagram(voice.to_vec().into())
                .unwrap();
        }
        from
    });

    let (mut direct, mut playable, mut delays) = (0, HashSet::new(), Vec::new());
    while let Ok(Ok(datagram)) =
        tokio::time::timeout(Duration::from_secs(1), to.connection.read_datagram()).await
    {
        let voice = Voice::parse(&datagram).unwrap();
        let sent = u64::from_le_bytes(voice.current[..8].try_into().unwrap());
        delays.push(start.elapsed().as_secs_f64() * 1000.0 - sent as f64 / 1000.0);
        direct += 1;
        playable.extend((0..3).filter_map(|n| voice.seq.checked_sub(n)));
    }
    let _from = sender.await.unwrap();
    delays.sort_by(f64::total_cmp);
    let p99 = delays[delays.len() * 99 / 100];
    println!(
        "angekommen {direct}, nutzbar {}, 99 % unter {p99:.0} ms",
        playable.len()
    );
    // Zwei Leitungen mit je 5 % Verlust: rund 90 % kommen direkt an.
    assert!(direct > PACKETS * 85 / 100, "{direct}");
    assert!(
        playable.len() as u32 > PACKETS * 97 / 100,
        "{}",
        playable.len()
    );
    // Höchstens 2 × 130 ms unterwegs, dazu die grobe Zeitauflösung von Windows.
    assert!(p99 < 320.0, "{p99}");
}
