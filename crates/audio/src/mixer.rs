//! Mischt die Sprecher im Audio-Callback. Alle Plätze werden vorab angelegt, damit beim
//! Kommen und Gehen weder Locks noch Allokationen nötig sind.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering::Relaxed};

use rtrb::RingBuffer;

use crate::codec::Error;
use crate::jitter::JitterBuffer;
use crate::receiver::Receiver;
use crate::{FRAME, limit, samples_to_hns};

/// So viele andere kann man gleichzeitig hören.
pub const SLOTS: usize = 8;

/// Messwerte eines Platzes. Zeiten in 100 ns.
#[derive(Default)]
pub struct SlotStats {
    /// Von der Aufnahme bis zur Wiedergabe.
    pub latency: AtomicI64,
    /// Verzögerung durch den Jitter-Buffer und ihr Zielwert.
    pub delay: AtomicI64,
    pub target: AtomicI64,
    pub concealed: AtomicU32,
    pub stretched: AtomicU32,
    pub skipped: AtomicU32,
    peak: AtomicU32,
    /// Vom Nutzer gewählte Lautstärke.
    gain: AtomicU32,
}

impl SlotStats {
    /// 1 lässt die Lautstärke, wie sie ist.
    pub fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Relaxed);
    }

    /// Höchster Pegel seit dem letzten Aufruf.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Relaxed))
    }
}

pub type Stats = Arc<[SlotStats; SLOTS]>;

pub struct Mixer {
    slots: Vec<JitterBuffer>,
    /// Zuletzt benutzte Lautstärke je Platz.
    gains: [f32; SLOTS],
    stats: Stats,
    scratch: Box<[f32]>,
}

impl Mixer {
    /// Liefert auch die Netzwerkseite der Plätze, genau `SLOTS` Stück.
    pub fn new() -> Result<(Self, Vec<Receiver>, Stats), Error> {
        let stats = Stats::default();
        let (mut slots, mut receivers) = (Vec::new(), Vec::new());
        for _ in 0..SLOTS {
            let (tx, rx) = RingBuffer::new(128);
            receivers.push(Receiver::new(tx));
            slots.push(JitterBuffer::new(rx)?);
        }
        stats.iter().for_each(|s| s.set_gain(1.0));
        let mixer = Self {
            slots,
            gains: [1.0; SLOTS],
            stats: stats.clone(),
            scratch: vec![0.0; FRAME].into(),
        };
        Ok((mixer, receivers, stats))
    }

    /// Echtzeitfähig. `now`: aktuelle Zeit. `play_time`: wann das erste Sample von `out` zu
    /// hören ist.
    pub fn fill(&mut self, out: &mut [f32], now: i64, play_time: Option<i64>) {
        out.fill(0.0);
        let period = out.len();
        let mut offset = 0;
        for part in out.chunks_mut(self.scratch.len()) {
            let start = samples_to_hns(offset);
            offset += part.len() as u64;
            let scratch = &mut self.scratch[..part.len()];
            let slots = self.slots.iter_mut().zip(&mut self.gains);
            for ((slot, gain), stats) in slots.zip(self.stats.iter()) {
                let wanted = f32::from_bits(stats.gain.load(Relaxed));
                if !slot.fill(scratch, now + start, period) {
                    *gain = wanted;
                    continue;
                }
                // Gleitend, ein Sprung würde knacken.
                let step = (wanted - *gain) / scratch.len() as f32;
                for (o, s) in part.iter_mut().zip(scratch.iter()) {
                    *gain += step;
                    *o += s * *gain;
                }
                *gain = wanted;
                let info = slot.info();
                if let (Some((captured, at)), Some(play_time)) = (info.captured, play_time) {
                    let latency = play_time + start + samples_to_hns(at as u64) - captured;
                    stats.latency.store(latency, Relaxed);
                }
                stats.delay.store(info.delay_hns, Relaxed);
                stats.target.store(info.target_hns, Relaxed);
                stats.concealed.store(info.concealed, Relaxed);
                stats.stretched.store(info.stretched, Relaxed);
                stats.skipped.store(info.skipped, Relaxed);
                let peak = scratch.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                // Bei positiven f32 ist die Bitfolge genauso geordnet wie der Wert.
                stats.peak.fetch_max(peak.to_bits(), Relaxed);
            }
        }
        for s in out {
            *s = limit(*s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{MAX_PACKET, VoiceEncoder};
    use crate::receiver::Arrived;

    /// Spielt Gleichspannung auf den angegebenen Plätzen und liefert den Spitzenwert.
    fn play(speakers: &[usize], level: f32, gain: f32) -> (f32, Stats) {
        let (mut mixer, mut receivers, stats) = Mixer::new().unwrap();
        speakers.iter().for_each(|i| stats[*i].set_gain(gain));
        let mut encoder = VoiceEncoder::new(64_000).unwrap();
        let mut phase = 0.0f32;
        let mut peak = 0.0f32;
        for n in 0..100i64 {
            let pcm = std::array::from_fn(|_| {
                phase += 440.0 * std::f32::consts::TAU / 48_000.0;
                phase.sin() * level
            });
            let mut packet = [0; MAX_PACKET];
            let len = encoder.encode(&pcm, &mut packet).unwrap();
            let now = n * 100_000;
            for i in speakers {
                receivers[*i].push(Arrived {
                    seq: n as u32,
                    count: n as u32,
                    current: &packet[..len],
                    arrival: now,
                    age: 200_000,
                    ..Default::default()
                });
            }
            let mut out = [0.0; FRAME];
            mixer.fill(&mut out, now, Some(now + 100_000));
            peak = out.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        (peak, stats)
    }

    #[test]
    fn speakers_are_summed_and_clamped() {
        let (one, stats) = play(&[3], 0.3, 1.0);
        let (two, _) = play(&[0, 5], 0.3, 1.0);
        let (many, _) = play(&[0, 1, 2, 3, 4], 0.3, 1.0);
        assert!((0.2..0.4).contains(&one), "{one}");
        assert!((two - 2.0 * one).abs() < 0.01, "{two}");
        assert!((0.95..=1.0).contains(&many), "{many}");
        let (louder, _) = play(&[3], 0.3, 2.0);
        assert!((louder - 2.0 * one).abs() < 0.01, "{louder}");
        assert_eq!(play(&[3], 0.3, 0.0).0, 0.0);
        assert!(stats[3].take_peak() > 0.2);
        assert_eq!(stats[0].take_peak(), 0.0);
        // Puffer plus 20 ms Aufnahme plus 10 ms Ausgabe.
        let latency = stats[3].latency.load(Relaxed) - stats[3].delay.load(Relaxed);
        assert!((250_000..350_000).contains(&latency), "{latency}");
    }
}
