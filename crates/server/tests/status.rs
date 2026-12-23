//! Statusseite.

mod common;

use std::time::Duration;

use common::TestServer;
use protocol::identity;
use protocol::net::Fingerprint;
use protocol::{ClientMessage, Report, SpeakerReport};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSWORD: &str = "geheim geheim";

/// Cookie einer angemeldeten Person namens Chef.
async fn sign_in(server: &TestServer) -> String {
    let device = Fingerprint::of(&identity::generate().unwrap().0);
    server.access.register(device, "Chef", PASSWORD).unwrap();
    server.access.set_active("Chef", false).unwrap();
    let body = format!(r#"{{"name":"chef","password":"{PASSWORD}"}}"#);
    let refused = post(server, "/anmelden", "", &body).await;
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
    server.access.set_active("Chef", true).unwrap();
    let answer = post(server, "/anmelden", "", &body).await;
    assert!(answer.contains("Secure; HttpOnly; SameSite=Strict"));
    let start = answer.find("session=").unwrap();
    answer[start..].split(';').next().unwrap().to_owned()
}

async fn post(server: &TestServer, path: &str, cookie: &str, body: &str) -> String {
    let size = body.len();
    let head = format!("POST {path} HTTP/1.1\r\nX-Claudecord: 1\r\nCookie: {cookie}");
    let text = format!("{head}\r\nContent-Length: {size}\r\n\r\n{body}");
    request(server, &text).await
}

async fn get(server: &TestServer, path: &str, cookie: &str) -> String {
    let text = format!("GET {path} HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\n\r\n");
    request(server, &text).await
}

async fn request(server: &TestServer, text: &str) -> String {
    request_from(server, common::LOCAL.0.into(), text).await
}

async fn request_from(server: &TestServer, from: std::net::IpAddr, text: &str) -> String {
    let (mut stream, other) = tokio::io::duplex(64 * 1024);
    let server = server.server.clone();
    tokio::spawn(async move { server::status::answer(other, from, &server).await.unwrap() });
    // In zwei Teilen, wie es im Netz vorkommen kann.
    let (start, rest) = text.split_at(text.len() - 5);
    stream.write_all(start.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    stream.write_all(rest.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn shows_measurements_but_nothing_private() {
    let server = TestServer::start();
    let cookie = sign_in(&server).await;

    let mut anna = server.join("Anna").await;
    let mut ben = server.join("Ben").await;
    anna.enter_voice(2).await;
    ben.enter_voice(2).await;
    ben.send(ClientMessage::Post {
        channel: 1,
        key: 1,
        text: "streng geheim".into(),
        files: Vec::new(),
    })
    .await;
    let hears = |id| SpeakerReport {
        id,
        latency_ms: 72,
        buffer_ms: 18,
        lost: 3,
        sent: 1000,
        concealed: 1,
    };
    let speakers = vec![hears(ben.id), hears(999)];
    let glitches = 4;
    anna.send(ClientMessage::Report(Report { glitches, speakers }))
        .await;
    anna.send(ClientMessage::History {
        channel: 1,
        before: None,
    })
    .await;
    while !matches!(anna.next().await, protocol::ServerMessage::History { .. }) {}

    let answer = get(&server, "/werte", &cookie).await;
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK"));
    let status: serde_json::Value = serde_json::from_str(body).unwrap();
    let a = &status["people"][0];
    assert_eq!(
        (&a["name"], &a["channel"]),
        (&"Anna".into(), &"The Well".into())
    );
    assert_eq!(a["glitches"], 4);
    // Wer nicht mehr da ist, taucht nicht auf.
    assert_eq!(a["hears"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&a["hears"][0]["name"], &a["hears"][0]["latency_ms"]),
        (&"Ben".into(), &72.into())
    );
    assert!(!body.contains("127.0.0.1") && !body.contains("geheim"));

    assert!(
        get(&server, "/", "")
            .await
            .contains("<title>Crumble Status")
    );
    for path in ["/chat.db", "/../schluessel.der", "//"] {
        assert!(
            get(&server, path, &cookie)
                .await
                .starts_with("HTTP/1.1 404"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn activates_new_accounts_and_deletes_users() {
    let server = TestServer::start();
    let cookie = sign_in(&server).await;
    let device = Fingerprint::of(&identity::generate().unwrap().0);
    for name in ["Anna", "Ben"] {
        let registered = server.access.register(device, name, PASSWORD);
        registered.unwrap();
    }
    let mut chris = server.join("Chris").await;
    let lists = async |expected: &str| {
        let body = get(&server, "/werte", &cookie).await;
        assert!(body.contains(expected), "{body}");
    };
    lists(r#""waiting":["Anna","Ben"],"users":["Chef","Chris"]"#).await;

    let act = async |cookie: &str, name: &str, action: &str| {
        let body = format!(r#"{{"name":"{name}","action":"{action}"}}"#);
        let answer = post(&server, "/konten", cookie, &body).await;
        answer["HTTP/1.1 ".len()..][..3].to_owned()
    };
    assert_eq!(act("", "Anna", "activate").await, "401");
    assert_eq!(act("session=0", "Chris", "delete").await, "401");
    assert_eq!(act(&cookie, "Anna", "activate").await, "200");
    assert_eq!(act(&cookie, "Anna", "activate").await, "409");
    assert_eq!(act(&cookie, "Ben", "delete").await, "200");
    lists(r#""waiting":[],"users":["Anna","Chef","Chris"]"#).await;

    // Wer gerade da ist, fliegt sofort hinaus.
    assert_eq!(act(&cookie, "chris", "delete").await, "200");
    assert!(chris.is_refused().await);
    assert_eq!(act(&cookie, "Chris", "delete").await, "409");
    lists(r#""users":["Anna","Chef"]"#).await;

    // Eine fremde Webseite kann den eigenen Kopf nicht setzen.
    let head = format!("POST /konten HTTP/1.1\r\nCookie: {cookie}");
    let foreign = format!("{head}\r\nContent-Length: 2\r\n\r\n{{}}");
    assert!(request(&server, &foreign).await.starts_with("HTTP/1.1 404"));
    // Wer gesperrt wird, ist sofort draußen.
    server.access.set_active("Chef", false).unwrap();
    let answer = get(&server, "/werte", &cookie).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
}

#[tokio::test]
async fn attempts_count_per_visitor_behind_the_proxy() {
    let server = TestServer::start();
    sign_in(&server).await;
    let proxy = "192.0.2.1".parse().unwrap();
    server.server.trust_proxy(proxy);
    let attempt = async |from, visitor: &str, password: &str| {
        let body = format!(r#"{{"name":"chef","password":"{password}"}}"#);
        let text = format!(
            "POST /anmelden HTTP/1.1\r\nX-Claudecord: 1\r\nX-Forwarded-For: 1.1.1.1, {visitor}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        request_from(&server, from, &text).await
    };
    for n in 0..51 {
        let answer = attempt(proxy, "198.51.100.1", "falsch").await;
        assert_eq!(answer.contains("Too many"), n == 50, "{n}: {answer}");
    }
    // Andere Besucher betrifft das nicht, und Erfolge zählen nicht.
    for _ in 0..52 {
        let answer = attempt(proxy, "198.51.100.2", PASSWORD).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
    // Wer nicht über den Proxy kommt, kann keine Adresse vortäuschen.
    let direct = "203.0.113.9".parse().unwrap();
    for n in 0..51 {
        let answer = attempt(direct, &format!("198.51.100.{n}"), "falsch").await;
        assert_eq!(answer.contains("Too many"), n == 50, "{n}: {answer}");
    }
}

#[tokio::test]
async fn a_reused_name_is_marked_and_old_sessions_end() {
    let server = TestServer::start();
    let cookie = sign_in(&server).await;
    let mut max = server.join("Max").await;
    let (channel, text) = (1, "hallo".to_owned());
    let post = ClientMessage::Post {
        channel,
        key: 1,
        text,
        files: Vec::new(),
    };
    max.send(post).await;
    max.next().await;
    max.connection.close(0u32.into(), b"");
    server.access.remove("Max").unwrap();
    let device = identity::generate().unwrap();
    let login = protocol::Login {
        name: "max".into(),
        password: PASSWORD.into(),
        register: true,
    };
    assert!(
        server
            .hello(server.address, device, Some(login))
            .await
            .is_err()
    );
    // Es gilt die frühere Schreibweise.
    let body = get(&server, "/werte", &cookie).await;
    assert!(
        body.contains(r#""known":["Max"],"waiting":["Max"]"#),
        "{body}"
    );

    // Ein neues Konto unter demselben Namen übernimmt keine Anmeldung.
    server.access.remove("Chef").unwrap();
    let device = Fingerprint::of(&identity::generate().unwrap().0);
    server.access.register(device, "Chef", PASSWORD).unwrap();
    server.access.set_active("Chef", true).unwrap();
    let answer = get(&server, "/werte", &cookie).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
}
