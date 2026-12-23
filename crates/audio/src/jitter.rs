//! Adaptiver Jitter-Buffer eines Sprechers. Läuft im Audio-Callback und dekodiert erst, wenn
//! die Samples gebraucht werden. Keine Allokation, keine Locks.
//!
//! Alles bezieht sich auf den Zeitpunkt, zu dem ein Paket bei bestmöglicher Laufzeit
//! angekommen wäre. `delay` ist, wie lange danach es gespielt wird, `target`, wie lange es
//! nötig ist, damit fast alle Pakete rechtzeitig da sind. Der Unterschied wird durch Dehnen
//! und Kürzen ausgeglichen. Laufen die Soundkarten auseinander, ändert sich `delay` von
//! selbst, die Taktabweichung wird also mit ausgeregelt.

use rtrb::Consumer;

use crate::codec::{MAX_PACKET, VoiceDecoder};
use crate::stretch::{BLOCK, MAX_LAG, lengthen, shorten};
use crate::{FRAME, hns_to_samples, samples_to_hns};

/// Ein Opus-Paket auf dem Weg vom Netzwerk zur Wiedergabe. Ohne Inhalt heißt es: Bis `seq` ist
/// Sprechpause. Zeiten in 100 ns.
#[derive(Clone)]
pub struct Packet {
    /// Wechselt mit jedem neuen Sprecher auf diesem Platz.
    pub generation: u32,
    pub seq: i64,
    pub arrival: i64,
    /// Wie alt der Inhalt bei der Ankunft ist, wenn das Paket ohne Verspätung kommt.
    pub age: i64,
    pub len: u16,
    pub data: [u8; MAX_PACKET],
}

impl Packet {
    pub const EMPTY: Self = Self {
        generation: 0,
        seq: i64::MIN,
        arrival: 0,
        age: 0,
        len: 0,
        data: [0; MAX_PACKET],
    };
}

const MS: i64 = 10_000;
pub(crate) const FRAME_HNS: i64 = 10 * MS;
/// Pakete, die auf ihre Wiedergabe warten können (1,28 s).
const STORE: i64 = 128;
/// Reserve für Verzögerungen beim Aufwecken der Threads.
const SAFETY: i64 = 5 * MS;
/// Erst ab diesem Überschuss wird gekürzt. Größer als eine Verlängerung, sonst schwingt es.
const EXCESS: i64 = 13 * MS;
/// Ab dieser Abweichung hat Geschwindigkeit Vorrang vor unhörbaren Schnitten.
const URGENT: i64 = 40 * MS;
/// Ab diesem Überschuss werden Pakete übersprungen, zum Beispiel nach einem Netzaussetzer.
const SKIP: i64 = 200 * MS;
/// So viele Pakete liegen in einer Sprechpause zwischen zwei Lebenszeichen.
pub(crate) const PAUSE_INTERVAL: u32 = 10;
/// Mindestabstand kleiner Korrekturen, in Paketen.
const STRETCH_PAUSE: u32 = 20;
/// So viele fehlende Pakete werden am Stück überbrückt.
const MAX_CONCEAL: i64 = 10;
/// Größere Schwankungen werden nicht mehr durch Warten ausgeglichen.
const MAX_LATENESS: i64 = 150 * MS;
/// Annahme über die Schwankung, solange noch nichts gemessen ist.
const INITIAL_LATENESS: i64 = 20 * MS;

/// Ankunftszeiten der letzten 10 Sekunden.
struct Arrivals {
    /// Abweichung vom Sendetakt in µs, bezogen auf `origin`.
    offsets: [i32; Self::WINDOW],
    len: usize,
    pos: usize,
    origin: i64,
    min: i32,
    /// Verspätung gegenüber dem schnellsten Paket, die 99,5 % einhalten.
    lateness: i64,
}

impl Arrivals {
    const WINDOW: usize = 1000;

    fn new() -> Self {
        Self {
            offsets: [0; Self::WINDOW],
            len: 0,
            pos: 0,
            origin: 0,
            min: 0,
            lateness: 0,
        }
    }

    fn clear(&mut self) {
        (self.len, self.pos) = (0, 0);
    }

    /// `count`: für so viele Pakete steht dieses eine.
    fn add(&mut self, seq: i64, arrival: i64, count: u32) {
        let ideal = arrival - seq * FRAME_HNS;
        if self.len == 0 {
            self.origin = ideal;
        }
        let offset = (ideal - self.origin) / 10;
        for _ in 0..count {
            self.offsets[self.pos] = offset.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            self.pos = (self.pos + 1) % Self::WINDOW;
            self.len = (self.len + 1).min(Self::WINDOW);
        }

        let offsets = &self.offsets[..self.len];
        self.min = offsets.iter().copied().min().unwrap_or(0);
        // Extrem verspätete zählen nicht: Nach einem Netzaussetzer bliebe die Verzögerung
        // sonst lange unnötig hoch.
        let mut usable = [0; Self::WINDOW];
        let mut n = 0;
        for offset in offsets {
            usable[n] = *offset;
            n += (*offset as i64 - self.min as i64 <= MAX_LATENESS / 10) as usize;
        }
        let rank = n - 1 - n / 200;
        let (_, late, _) = usable[..n].select_nth_unstable(rank);
        self.lateness = (*late as i64 - self.min as i64) * 10;
    }

    /// Frühestmögliche Ankunft von Paket 0.
    fn base(&self) -> i64 {
        self.origin + self.min as i64 * 10
    }
}

/// Zustand zum Anzeigen.
#[derive(Default, Clone, Copy, Debug)]
pub struct Info {
    pub delay_hns: i64,
    pub target_hns: i64,
    /// Aufnahmezeit des zuletzt begonnenen Pakets und seine Position in `out`.
    pub captured: Option<(i64, usize)>,
    /// Überbrückte Pakete.
    pub concealed: u32,
    /// Dehnungen und Kürzungen.
    pub stretched: u32,
    /// Übersprungene Pakete.
    pub skipped: u32,
}

pub struct JitterBuffer {
    input: Consumer<Packet>,
    store: Box<[Packet]>,
    generation: u32,
    decoder: VoiceDecoder,
    arrivals: Arrivals,
    /// Verspätung vor der letzten Pause, gilt bis genug neue Messwerte da sind.
    prior: i64,

    playing: bool,
    /// Nächstes zu spielendes Paket.
    next: i64,
    /// Überbrückungen, seit zuletzt ein Paket gespielt wurde. Erst mit dem nächsten Paket
    /// zeigt sich, ob sie eines ersetzt haben oder eines nur verspätet war.
    concealed: i64,
    since_stretch: u32,
    /// Bis hierhin hat der Sender eine Sprechpause gemeldet.
    silent_until: i64,
    /// Der Vorlauf am Satzanfang kam verspätet, die Zeit wird gerade aufgeholt.
    catching_up: bool,
    /// Vergebliche Versuche beim Aufholen seit dem letzten Schnitt.
    failed: u8,

    pcm: Box<[f32; BLOCK + MAX_LAG]>,
    pos: usize,
    len: usize,

    /// Geglättete Zeit, zu der Sample 0 der Ausgabe abgeholt worden wäre.
    clock: Option<i64>,
    written: u64,
    info: Info,
}

impl JitterBuffer {
    pub fn new(input: Consumer<Packet>) -> Result<Self, crate::codec::Error> {
        Ok(Self {
            input,
            store: vec![Packet::EMPTY; STORE as usize].into(),
            generation: 0,
            decoder: VoiceDecoder::new()?,
            arrivals: Arrivals::new(),
            prior: INITIAL_LATENESS,
            playing: false,
            next: i64::MIN,
            concealed: 0,
            since_stretch: 0,
            silent_until: i64::MIN,
            catching_up: false,
            failed: 0,
            pcm: Box::new([0.0; BLOCK + MAX_LAG]),
            pos: 0,
            len: 0,
            clock: None,
            written: 0,
            info: Info::default(),
        })
    }

    pub fn info(&self) -> Info {
        self.info
    }

    /// Füllt `out`. `now` ist die aktuelle Zeit, `period`, wie viele Samples pro Callback
    /// geholt werden. Liefert `false`, wenn nur Stille herauskam.
    pub fn fill(&mut self, out: &mut [f32], now: i64, period: usize) -> bool {
        let ideal = now - samples_to_hns(self.written);
        let clock = match self.clock {
            Some(c) if (ideal - c).abs() < 50 * MS => c + (ideal - c) / 32,
            _ => ideal,
        };
        self.clock = Some(clock);
        self.info.captured = None;
        self.receive();

        let lateness = match self.arrivals.len {
            0..100 => self.arrivals.lateness.max(self.prior),
            _ => self.arrivals.lateness,
        };
        let target = lateness + samples_to_hns(period as u64) + SAFETY;
        self.info.target_hns = target;

        let mut done = 0;
        while done < out.len() {
            if self.pos == self.len {
                let time = clock + samples_to_hns(self.written + done as u64);
                if !self.next_frame(time, target, done) {
                    break;
                }
            }
            let n = (self.len - self.pos).min(out.len() - done);
            out[done..done + n].copy_from_slice(&self.pcm[self.pos..self.pos + n]);
            self.pos += n;
            done += n;
        }
        out[done..].fill(0.0);
        self.written += out.len() as u64;
        done > 0
    }

    fn receive(&mut self) {
        while let Ok(packet) = self.input.pop() {
            if packet.generation != self.generation {
                self.restart(packet.generation);
            }
            if self.playing && packet.seq >= self.next + STORE {
                self.pause();
            }
            // Auch zu spät gekommene zählen, gerade sie zeigen, dass das Ziel zu klein ist.
            if packet.len == 0 {
                self.arrivals
                    .add(packet.seq, packet.arrival, PAUSE_INTERVAL);
                self.silent_until = self.silent_until.max(packet.seq);
                continue;
            }
            self.arrivals.add(packet.seq, packet.arrival, 1);
            if packet.seq >= self.next {
                let index = packet.seq.rem_euclid(STORE) as usize;
                self.store[index] = packet;
            }
        }
    }

    fn restart(&mut self, generation: u32) {
        self.generation = generation;
        self.store.iter_mut().for_each(|p| p.seq = i64::MIN);
        self.arrivals.clear();
        self.prior = INITIAL_LATENESS;
        self.next = i64::MIN;
        self.silent_until = i64::MIN;
        self.info = Info::default();
        self.pause();
        // Kann bei einem gültigen Decoder nicht fehlschlagen.
        let _ = self.decoder.reset();
    }

    fn pause(&mut self) {
        self.playing = false;
        self.concealed = 0;
    }

    fn stored(&self, seq: i64) -> bool {
        self.store[seq.rem_euclid(STORE) as usize].seq == seq
    }

    /// Frühestes Paket, das noch zu spielen ist.
    fn earliest(&self) -> Option<i64> {
        self.store
            .iter()
            .map(|p| p.seq)
            .filter(|s| *s != i64::MIN && *s >= self.next)
            .min()
    }

    fn has_later(&self) -> bool {
        self.store.iter().any(|p| p.seq > self.next)
    }

    /// `delay`, wenn `seq` zum Zeitpunkt `time` beginnt.
    fn delay(&self, seq: i64, time: i64) -> i64 {
        time - self.arrivals.base() - seq * FRAME_HNS
    }

    /// Legt das nächste Stück in `pcm`. `false`: Es gibt gerade nichts zu spielen.
    fn next_frame(&mut self, time: i64, target: i64, offset: usize) -> bool {
        (self.pos, self.len) = (0, 0);
        let earliest = self.earliest();
        if !self.playing {
            match earliest {
                Some(seq) if self.delay(seq, time) >= target => {
                    // Nach einer Sprechpause fängt der Codec auf beiden Seiten neu an.
                    if self.silent_until >= self.next {
                        let _ = self.decoder.reset();
                        self.catching_up = true;
                        self.failed = 0;
                    }
                    self.silent_until = i64::MIN;
                    self.next = seq;
                    self.playing = true;
                }
                _ => return false,
            }
        }

        if let Some(seq) = earliest {
            // Überbrückungen haben fehlende Pakete ersetzt.
            let replaced = (seq - self.next).min(self.concealed);
            self.next += replaced;
            self.concealed -= replaced;
            // Das Paket war nur verspätet. Es nachzuholen vergrößert die Verzögerung. Ist
            // sie schon groß genug, wird es ausgelassen.
            while self.concealed > 0
                && self.stored(self.next)
                && self.delay(self.next, time) > target + EXCESS
            {
                self.next += 1;
                self.concealed -= 1;
            }
            if self.stored(self.next) {
                self.concealed = 0;
            }
            if self.delay(self.next, time) > target + SKIP {
                while self.delay(self.next, time) > target && self.has_later() {
                    self.next += 1;
                    self.info.skipped += 1;
                }
            }
        }

        let delay = self.delay(self.next, time);
        self.info.delay_hns = delay;
        if self.decode_next(0) {
            let seq = self.next - 1;
            let age = self.store[seq.rem_euclid(STORE) as usize].age;
            // Bezogen auf das schnellste Paket, sonst fehlt die Verspätung in der Rechnung.
            let captured = self.arrivals.base() + seq * FRAME_HNS - age;
            self.info.captured = Some((captured, offset));
            self.concealed = 0;
            self.len = self.adjust(delay - target);
            return true;
        }

        if earliest.is_none() && self.silent_until >= self.next {
            // Laufzeit und Schwankung bleiben gültig, die Lebenszeichen halten sie aktuell.
            self.pause();
            return false;
        }
        if self.concealed >= MAX_CONCEAL {
            self.pause();
            if self.earliest().is_none() {
                // Nach einer Pause kann die Laufzeit eine ganz andere sein.
                self.prior = self.arrivals.lateness.clamp(INITIAL_LATENESS, 100 * MS);
                self.arrivals.clear();
            }
            return false;
        }
        let frame: &mut [f32; FRAME] = self.pcm.first_chunk_mut().expect("groß genug");
        if self.decoder.conceal(frame).is_err() {
            frame.fill(0.0);
        }
        self.concealed += 1;
        self.info.concealed += 1;
        self.len = FRAME;
        true
    }

    /// Dekodiert das nächste Paket nach `pcm[at..]`. `false`, wenn es fehlt oder ungültig ist.
    fn decode_next(&mut self, at: usize) -> bool {
        let packet = &self.store[self.next.rem_euclid(STORE) as usize];
        if packet.seq == self.next
            && let Some(data) = packet.data.get(..packet.len as usize)
            && let Some(frame) = self.pcm[at..].first_chunk_mut()
            && self.decoder.decode(data, frame).is_ok()
        {
            self.next += 1;
            return true;
        }
        false
    }

    /// Dehnt oder kürzt, falls nötig. Dafür wird das folgende Paket mit dazugenommen, fehlt
    /// es noch, bleibt alles, wie es ist. Liefert die Zahl der Samples in `pcm`.
    fn adjust(&mut self, excess: i64) -> usize {
        self.since_stretch = self.since_stretch.saturating_add(1);
        self.catching_up &= excess > EXCESS;
        let urgent = excess.abs() > URGENT;
        if (0..=EXCESS).contains(&excess)
            || (!urgent && !self.catching_up && self.since_stretch < STRETCH_PAUSE)
            || !self.decode_next(FRAME)
        {
            return FRAME;
        }
        let similarity = match (self.catching_up, urgent) {
            // Geräusche wiederholen sich nicht. Dort immer weniger verlangen, eine unsaubere
            // Schnittstelle fällt weniger auf als anhaltende Verzögerung.
            (true, _) => 0.7 - 0.2 * self.failed as f32,
            (false, true) => 0.5,
            (false, false) => 0.85,
        };
        let len = if excess > 0 {
            shorten(
                &mut self.pcm[..],
                hns_to_samples(excess) as usize,
                similarity,
            )
        } else {
            lengthen(&mut self.pcm[..], similarity)
        };
        self.failed = match len {
            BLOCK => self.failed.saturating_add(1),
            _ => 0,
        };
        if len != BLOCK {
            self.since_stretch = 0;
            self.info.stretched += 1;
        }
        len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::VoiceEncoder;
    use rtrb::RingBuffer;
    use std::collections::BTreeMap;

    struct Random(u32);
    impl Random {
        /// Gleichverteilt von 0 bis 1.
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f64 / u32::MAX as f64
        }
    }

    #[derive(Clone, Copy)]
    struct Net {
        seconds: i64,
        loss: f64,
        jitter_ms: f64,
        /// Abweichung der Aufnahme von der Wiedergabe.
        drift_ppm: f64,
        /// Jedes Paket trägt auch die zwei vorigen.
        redundant: bool,
        /// Von 5 bis 5,5 s kommt nichts an, danach alles auf einmal.
        outage: bool,
    }

    const GOOD: Net = Net {
        seconds: 60,
        loss: 0.0,
        jitter_ms: 0.0,
        drift_ppm: 0.0,
        redundant: true,
        outage: false,
    };

    struct Outcome {
        info: Info,
        /// Mittlere und größte Verzögerung je Zehntel der Laufzeit, in ms.
        delays: Vec<(f64, f64)>,
        silent_callbacks: u32,
    }

    impl Outcome {
        fn concealed_percent(&self, net: Net) -> f64 {
            self.info.concealed as f64 * 100.0 / (net.seconds * 100) as f64
        }
    }

    /// Spielt ein Gespräch mit simulierter Uhr durch.
    fn simulate(net: Net) -> Outcome {
        // Ein durchgehender Ton mit Obertönen, eine Sekunde, wird wiederholt.
        let mut encoder = VoiceEncoder::new(64_000).unwrap();
        let packets: Vec<Vec<u8>> = (0..100)
            .map(|n| {
                let pcm = std::array::from_fn(|i| {
                    let t = (n * FRAME + i) as f32 / 48_000.0 * std::f32::consts::TAU;
                    0.2 * (150.0 * t).sin() + 0.1 * (300.0 * t).sin() + 0.05 * (900.0 * t).sin()
                });
                let mut data = [0; MAX_PACKET];
                let len = encoder.encode(&pcm, &mut data).unwrap();
                data[..len].to_vec()
            })
            .collect();

        let (mut tx, rx) = RingBuffer::new(256);
        let mut buffer = JitterBuffer::new(rx).unwrap();
        let mut random = Random(12345);
        let mut in_flight: BTreeMap<(i64, i64), i64> = BTreeMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut sent = 0;
        let frame = FRAME_HNS as f64 * (1.0 + net.drift_ppm / 1e6);
        let callbacks = net.seconds * 100;
        let mut out = [0.0; 480];
        let mut delays = vec![(0.0, 0.0f64, 0); 10];
        let mut silent_callbacks = 0;

        for n in 0..callbacks {
            let now = n * 10 * MS + (random.next() * 2e4) as i64;
            while (sent as f64 * frame) as i64 <= now {
                let time = (sent as f64 * frame) as i64;
                if random.next() >= net.loss {
                    let mut arrival = time + 20 * MS + (random.next() * net.jitter_ms * 1e4) as i64;
                    if net.outage && (50_000_000..55_000_000).contains(&arrival) {
                        arrival = 55_000_000;
                    }
                    in_flight.insert((arrival, sent), time);
                }
                sent += 1;
            }
            while let Some((&(arrival, seq), &time)) = in_flight.first_key_value()
                && arrival <= now
            {
                in_flight.pop_first();
                let first = if net.redundant { seq - 2 } else { seq };
                for seq in first.max(0)..=seq {
                    if !seen.insert(seq) {
                        continue;
                    }
                    let data = &packets[(seq % 100) as usize];
                    let mut p = Packet {
                        generation: 1,
                        seq,
                        arrival,
                        age: arrival - time,
                        ..Packet::EMPTY
                    };
                    p.len = data.len() as u16;
                    p.data[..data.len()].copy_from_slice(data);
                    assert!(tx.push(p).is_ok());
                }
            }
            if !buffer.fill(&mut out, now, 480) {
                silent_callbacks += 1;
            }
            let delay = buffer.info().delay_hns as f64 / MS as f64;
            let d = &mut delays[(n * 10 / callbacks) as usize];
            *d = (d.0 + delay, d.1.max(delay), d.2 + 1);
        }
        Outcome {
            info: buffer.info(),
            delays: delays.iter().map(|d| (d.0 / d.2 as f64, d.1)).collect(),
            silent_callbacks,
        }
    }

    #[test]
    fn good_network_keeps_delay_low() {
        let r = simulate(GOOD);
        assert_eq!((r.info.concealed, r.info.skipped), (0, 0));
        assert!(r.delays[9].1 < 35.0, "{:?}", r.delays);
        assert!(r.silent_callbacks < 10);
    }

    /// Bedingungen aus Etappe 1: 30 Minuten, 5 % Verlust, 30 ms Schwankung.
    fn half_hour(drift_ppm: f64) {
        let net = Net {
            seconds: 1800,
            loss: 0.05,
            jitter_ms: 30.0,
            drift_ppm,
            ..GOOD
        };
        let r = simulate(net);
        println!(
            "{drift_ppm} ppm: {:?} {:.2} % {:?}",
            r.info,
            r.concealed_percent(net),
            r.delays
        );
        assert!(r.concealed_percent(net) < 1.0);
        assert_eq!(r.info.skipped, 0);
        assert!(r.silent_callbacks < 10);
        // Weder wächst die Verzögerung noch läuft der Puffer leer.
        for (mean, max) in r.delays {
            assert!((30.0..75.0).contains(&mean) && max < 110.0, "{mean} {max}");
        }
    }

    #[test]
    fn half_hour_with_fast_sender() {
        half_hour(-200.0);
    }

    #[test]
    fn half_hour_with_slow_sender() {
        half_hour(200.0);
    }

    #[test]
    fn redundancy_hides_single_losses() {
        let with = Net { loss: 0.05, ..GOOD };
        let without = Net {
            redundant: false,
            ..with
        };
        let (a, b) = (simulate(with), simulate(without));
        let (a, b) = (a.concealed_percent(with), b.concealed_percent(without));
        assert!(a < 1.0 && b > 3.0, "{a} {b}");
    }

    #[test]
    fn recovers_from_outage() {
        let r = simulate(Net {
            seconds: 30,
            outage: true,
            ..GOOD
        });
        println!("{:?} {:?}", r.info, r.delays);
        assert!(r.info.concealed < 20);
        // Kurz danach ist ein Gespräch wieder möglich.
        assert!(r.delays[3].0 < 180.0, "{:?}", r.delays);
        // Ab der zehnten bis fünfzehnten Sekunde ist alles wieder wie vorher.
        assert!(r.delays[6].0 < 45.0, "{:?}", r.delays);
    }

    #[test]
    fn new_generation_starts_over() {
        let (mut tx, rx) = RingBuffer::new(16);
        let mut buffer = JitterBuffer::new(rx).unwrap();
        let mut out = [0.0; 480];
        for (generation, seq) in [(1, 1000), (2, 0)] {
            tx.push(Packet {
                generation,
                seq,
                len: 1,
                ..Packet::EMPTY
            })
            .ok()
            .unwrap();
            buffer.fill(&mut out, 0, 480);
            assert_eq!(buffer.earliest(), Some(seq));
        }
    }
}
