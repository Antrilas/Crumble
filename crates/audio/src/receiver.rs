//! Netzwerkseite eines Sprecherplatzes: nummeriert durch, sortiert Doppelte aus und reicht
//! die Pakete an den Jitter-Buffer im Audio-Callback weiter.

use rtrb::Producer;

use crate::codec::MAX_PACKET;
use crate::jitter::{FRAME_HNS, Packet};

pub struct Receiver {
    out: Producer<Packet>,
    generation: u32,
    /// Höchste bisher gesehene Nummer, ohne Überlauf weitergezählt.
    highest: Option<i64>,
    /// Bit n: `highest - n` wurde schon weitergegeben.
    seen: u64,
    first: i64,
    /// Erste und höchste Zählnummer der Datagramme.
    counts: Option<(i64, i64)>,
    received: u64,
}

/// Ein Datagramm, wie es ankam. Zeiten in 100 ns.
#[derive(Clone, Copy, Default)]
pub struct Arrived<'a> {
    pub seq: u32,
    /// Nummer des Datagramms, ohne Lücken gezählt.
    pub count: u32,
    /// So viele Pakete später gesendet als normal.
    pub held: u8,
    /// Die Pakete `seq - 1` und `seq - 2`, leer, wenn sie fehlen.
    pub previous: [&'a [u8]; 2],
    /// Leer in einer Sprechpause.
    pub current: &'a [u8],
    pub arrival: i64,
    /// Wie alt `current` bei der Ankunft ist.
    pub age: i64,
}

impl Receiver {
    pub fn new(out: Producer<Packet>) -> Self {
        Self {
            out,
            generation: 0,
            highest: None,
            seen: 0,
            first: 0,
            counts: None,
            received: 0,
        }
    }

    /// Bereitet auf einen neuen Sprecher vor.
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        (self.highest, self.seen) = (None, 0);
        (self.counts, self.received) = (None, 0);
    }

    pub fn push(&mut self, a: Arrived) {
        let seq = match self.highest {
            None => {
                self.first = a.seq as i64;
                self.first
            }
            Some(highest) => unwrap(a.seq, highest),
        };
        let (first, highest) = self.counts.unwrap_or((a.count as i64, a.count as i64));
        self.counts = Some((first, highest.max(unwrap(a.count, highest))));
        self.received += 1;
        // So, als wäre es rechtzeitig gesendet worden. Sonst sähe es nach Netzschwankung aus.
        let held = a.held as i64 * FRAME_HNS;
        let (arrival, age) = (a.arrival - held, a.age - held);
        // Die ältesten zuerst, damit sie nicht als überholt gelten.
        for (back, data) in [(2, a.previous[1]), (1, a.previous[0])] {
            if !data.is_empty() && seq - back >= self.first {
                self.forward(seq - back, data, arrival, age);
            }
        }
        self.forward(seq, a.current, arrival, age);
    }

    /// Verlorene und insgesamt gesendete Datagramme.
    pub fn loss(&self) -> (u64, u64) {
        let sent = self.counts.map_or(0, |(a, b)| (b - a + 1) as u64);
        (sent.saturating_sub(self.received), sent)
    }

    fn forward(&mut self, seq: i64, data: &[u8], arrival: i64, age: i64) {
        let highest = self.highest.unwrap_or(seq - 1);
        if seq > highest {
            self.seen = self.seen.checked_shl((seq - highest) as u32).unwrap_or(0);
            self.highest = Some(seq);
        }
        let back = self.highest.unwrap_or(seq) - seq;
        if back >= 64 || self.seen & (1 << back) != 0 || data.len() > MAX_PACKET {
            return;
        }
        // Ein Lebenszeichen belegt seine Nummer nicht, der Vorlauf kann sie noch füllen.
        if !data.is_empty() {
            self.seen |= 1 << back;
        }
        // Ist der Ring voll, steht die Wiedergabe, und das Paket ist ohnehin wertlos.
        if let Ok(chunk) = self.out.write_chunk_uninit(1) {
            let mut packet = Packet {
                generation: self.generation,
                seq,
                arrival,
                age,
                len: data.len() as u16,
                ..Packet::EMPTY
            };
            packet.data[..data.len()].copy_from_slice(data);
            chunk.fill_from_iter([packet]);
        }
    }
}

/// Führt eine Nummer ohne Überlauf weiter. `near` liegt in der Nähe.
fn unwrap(number: u32, near: i64) -> i64 {
    near + number.wrapping_sub(near as u32) as i32 as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    fn duplicates_are_dropped_and_losses_recovered() {
        let (tx, mut rx) = RingBuffer::new(100);
        let mut r = Receiver::new(tx);
        r.reset();
        let start = u32::MAX - 1; // Überlauf der Nummer mitprüfen
        // 1 und 2 gehen verloren, 5 überholt 4, 0 kommt doppelt.
        for n in [0, 0, 3, 5, 4] {
            let [a, b, current] = [99, 98, 100].map(|x| [n as u8 + x]);
            let previous: [&[u8]; 2] = [&a, &b];
            r.push(Arrived {
                seq: start.wrapping_add(n),
                count: start.wrapping_add(n),
                previous,
                current: &current,
                arrival: 7,
                age: 9,
                ..Default::default()
            });
        }
        let mut got = Vec::new();
        while let Ok(p) = rx.pop() {
            assert_eq!((p.generation, p.len, p.arrival, p.age), (1, 1, 7, 9));
            got.push((p.seq - start as i64, p.data[0]));
        }
        let expected = [(0, 100), (1, 101), (2, 102), (3, 103), (4, 104), (5, 105)];
        assert_eq!(got, expected);
        assert_eq!(r.loss(), (1, 6)); // Das doppelte gleicht in der Zählung ein verlorenes aus.
        r.reset();
        assert_eq!(r.loss(), (0, 0));
    }

    #[test]
    fn preroll_fills_numbers_after_a_pause() {
        let (tx, mut rx) = RingBuffer::new(100);
        let mut r = Receiver::new(tx);
        r.reset();
        // Pause bis 10, dann ab 8 Vorlauf, der bei 12 gesendet wird.
        let sent = [(5, 0), (10, 0), (8, 4), (9, 3), (10, 2), (11, 1), (12, 0)];
        for (count, (seq, held)) in sent.into_iter().enumerate() {
            let current: &[u8] = if count < 2 { &[] } else { &[1] };
            r.push(Arrived {
                seq,
                count: count as u32,
                held,
                current,
                arrival: (count.max(2) as i64) * 1_000_000,
                ..Default::default()
            });
        }
        let got: Vec<_> = std::iter::from_fn(|| rx.pop().ok())
            .map(|p| (p.seq, p.len))
            .collect();
        let expected = [(5, 0), (10, 0), (8, 1), (9, 1), (10, 1), (11, 1), (12, 1)];
        assert_eq!(got, expected);
        assert_eq!(r.loss(), (0, 7));
    }
}
