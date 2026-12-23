//! Ein laufendes Gespräch: eigenes Mikrofon senden, die anderen empfangen.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use audio::device::{self, Error, Kind};
use audio::mixer::{Mixer, SLOTS, SlotStats, Stats};
use audio::receiver::{Arrived, Receiver};
use audio::sender::Outgoing;
use protocol::voice::Voice;
use protocol::{PeerId, Report, SpeakerReport};
use quinn::Connection;

use crate::AudioOptions;
use crate::engine::{Engine, SharedMic};

/// Die aktuelle Verbindung. Wechselt nach einem Netzabbruch, das Gespräch läuft weiter.
pub type Line = Arc<Mutex<Option<Connection>>>;

pub struct Call {
    engine: Engine,
    slots: Vec<Receiver>,
    stats: Stats,
    speakers: HashMap<PeerId, usize>,
}

impl Call {
    /// Öffnet Mikrofon und Ausgabe. Dauert bis zu einige hundert Millisekunden.
    /// Ist ein gewähltes Gerät nicht angeschlossen, springt das Standardgerät ein.
    pub fn start(audio: &AudioOptions, line: Line, mic: SharedMic) -> Result<Self, Error> {
        let audio = available_devices(audio)?;
        let (mixer, slots, stats) = Mixer::new()?;
        let engine = Engine::start(&audio, mixer, mic, move |packet| {
            let line = line.lock().expect("Leitung beschädigt");
            if let Some(connection) = &*line {
                send(connection, packet);
            }
        })?;
        Ok(Self {
            engine,
            slots,
            stats,
            speakers: HashMap::new(),
        })
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn stop(self) -> Result<(), Error> {
        self.engine.stop()
    }

    /// Legt fest, wer wie laut zu hören ist. Wer neu ist und keinen Platz mehr findet, bleibt
    /// stumm.
    pub fn set_speakers(&mut self, wanted: &[(PeerId, f32)]) {
        self.speakers
            .retain(|id, _| wanted.iter().any(|w| w.0 == *id));
        for (id, gain) in wanted {
            if let Some(slot) = self.speakers.get(id) {
                self.stats[*slot].set_gain(*gain);
                continue;
            }
            let free = (0..SLOTS).find(|slot| self.speakers.values().all(|used| used != slot));
            if let Some(slot) = free {
                self.slots[slot].reset();
                self.stats[slot].set_gain(*gain);
                self.speakers.insert(*id, slot);
            }
        }
    }

    pub fn receive(&mut self, datagram: &[u8], half_rtt: i64) {
        let Some(voice) = Voice::parse(datagram) else {
            return;
        };
        if let Some(slot) = self.speakers.get(&voice.speaker) {
            self.slots[*slot].push(Arrived {
                seq: voice.seq,
                count: voice.count,
                held: voice.held,
                previous: voice.previous,
                current: voice.current,
                arrival: device::now_hns(),
                age: half_rtt + voice.age as i64 * 1000,
            });
        }
    }

    /// Für die Statusseite des Servers.
    pub fn report(&self) -> Report {
        let ms = |t: &AtomicI64| (t.load(Relaxed) / 10_000).clamp(0, u16::MAX as i64) as u16;
        let speakers = self
            .speakers()
            .map(|(id, stats, (lost, sent))| SpeakerReport {
                id,
                latency_ms: ms(&stats.latency),
                buffer_ms: ms(&stats.delay),
                lost: lost as u32,
                sent: sent as u32,
                concealed: stats.concealed.load(Relaxed),
            });
        Report {
            glitches: self.engine.glitches(),
            speakers: speakers.collect(),
        }
    }

    /// Messwerte pro Sprecher, dazu verlorene und gesendete Datagramme.
    pub fn speakers(&self) -> impl Iterator<Item = (PeerId, &SlotStats, (u64, u64))> {
        self.speakers
            .iter()
            .map(|(id, slot)| (*id, &self.stats[*slot], self.slots[*slot].loss()))
    }
}

/// Ersetzt Geräte, die nicht angeschlossen sind, durch das Standardgerät.
pub fn available_devices(audio: &AudioOptions) -> Result<AudioOptions, Error> {
    Ok(AudioOptions {
        input: available(Kind::Input, &audio.input)?,
        output: available(Kind::Output, &audio.output)?,
        ..*audio
    })
}

fn available(kind: Kind, name: &Option<String>) -> Result<Option<String>, Error> {
    let Some(name) = name else {
        return Ok(None);
    };
    let wanted = name.to_lowercase();
    let found = device::list(kind)?
        .iter()
        .any(|(name, _)| name.to_lowercase().contains(&wanted));
    Ok(found.then(|| name.clone()))
}

fn send(connection: &Connection, packet: Outgoing) {
    let age = device::now_hns() - packet.captured + half_rtt_hns(connection);
    let mut voice = Voice {
        speaker: 0,
        seq: packet.seq,
        count: packet.count,
        held: packet.held,
        age: (age / 1000).clamp(0, u16::MAX as i64) as u16,
        previous: packet.previous,
        current: packet.current,
    };
    let limit = connection.max_datagram_size().unwrap_or(0);
    for i in [1, 0] {
        if voice.size() > limit {
            voice.previous[i] = &[];
        }
    }
    // Fehler heißt: Verbindung weg, darum kümmert sich die Sitzung.
    let _ = connection.send_datagram(voice.to_vec().into());
}

pub fn half_rtt_hns(connection: &Connection) -> i64 {
    (connection.rtt().as_nanos() / 200) as i64
}
