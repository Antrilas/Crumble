//! Seite mit den Messwerten der Verbindung.

use claudecord_client::stats::{Losses, Summary};
use slint::{ModelRc, VecModel};

use crate::app::{App, with_app};
use crate::{MainWindow, StatGroup, StatRow};

/// Ab diesen Werten ist etwas auffällig oder schlecht, wie auf der Statusseite des Servers.
const PING: [f32; 2] = [60.0, 120.0];
const LATENCY: [f32; 2] = [150.0, 250.0];
const LOSS: [f32; 2] = [2.0, 10.0];
const NEVER: [f32; 2] = [f32::MAX; 2];

pub fn connect(ui: &MainWindow) {
    ui.on_open_stats(|| {
        with_app(|app| {
            app.ui.set_stats_open(true);
            app.show_stats();
            app.update_timer();
        })
    });
}

impl App {
    pub fn show_stats(&self) {
        let history = &self.history;
        let mut rows = Vec::new();
        rows.extend(row("Ping", history.ping.summary(), milliseconds, PING));
        rows.extend(row("Packet loss", history.losses.summary(), percent, LOSS));
        let (incoming, outgoing) = (history.incoming.summary(), history.outgoing.summary());
        rows.extend(row("Incoming traffic", incoming, traffic, NEVER));
        rows.extend(row("Outgoing traffic", outgoing, traffic, NEVER));
        let mut note = match (self.state.online, rows.is_empty()) {
            (false, _) => "Not connected.".into(),
            (true, true) => "Measuring …".into(),
            (true, false) => format!("{} on the way to the server.", dropped(&history.losses)),
        };
        if self.state.voice().is_some() {
            let glitches = history.glitches.total().0;
            note += &format!(" Audio dropouts on this PC: {glitches}.");
        }
        let mut groups = vec![group("Server", rows, note)];
        for speaker in &history.speakers {
            let Some(peer) = self.state.peers.get(&speaker.id) else {
                continue;
            };
            let latency = speaker.latency.summary();
            let mut rows = Vec::new();
            rows.extend(row("Latency", latency, milliseconds, LATENCY));
            let buffer = speaker.buffer.summary();
            rows.extend(row("Buffer", buffer, milliseconds, NEVER));
            rows.extend(row("Packet loss", speaker.losses.summary(), percent, LOSS));
            let gaps = speaker.concealed.total().0;
            let note = format!("{}. Gaps covered: {gaps}.", dropped(&speaker.losses));
            groups.push(group(&format!("Hearing {}", peer.name), rows, note));
        }
        self.ui.set_stats(ModelRc::new(VecModel::from(groups)));
    }
}

fn group(title: &str, rows: Vec<StatRow>, note: String) -> StatGroup {
    StatGroup {
        title: title.into(),
        rows: ModelRc::new(VecModel::from(rows)),
        note: note.into(),
    }
}

fn row(
    name: &str,
    summary: Option<Summary>,
    text: fn(f32) -> String,
    limits: [f32; 2],
) -> Option<StatRow> {
    let Summary {
        now,
        average,
        worst,
    } = summary?;
    let level = |value| limits.iter().filter(|limit| value >= **limit).count() as i32;
    Some(StatRow {
        name: name.into(),
        now: text(now).into(),
        average: text(average).into(),
        worst: text(worst).into(),
        now_level: level(now),
        average_level: level(average),
        worst_level: level(worst),
    })
}

fn milliseconds(value: f32) -> String {
    format!("{value:.0} ms")
}

fn traffic(value: f32) -> String {
    format!("{value:.1} kB/s")
}

fn percent(value: f32) -> String {
    format!("{value:.1} %")
}

fn dropped(losses: &Losses) -> String {
    let (lost, sent) = losses.total();
    format!("Last minute: {lost} of {sent} packets dropped")
}
