//! Macht aus aufbereitetem Mikrofonton Datagramme. In Sprechpausen gehen nur ab und zu
//! Lebenszeichen hinaus, beim Einsetzen der Sprache auch das kurz davor Aufgenommene.

use crate::FRAME;
use crate::codec::{Error, MAX_PACKET, VoiceEncoder};
use crate::jitter::PAUSE_INTERVAL;

/// So viele Pakete vor dem Einsetzen der Sprache bleiben gespeichert. Die Erkennung braucht
/// gemessen bis zu 120 ms.
const PREROLL: usize = 13;
/// So viele leise Pakete vor dem ersten hörbaren werden trotzdem gesendet.
const LEAD: usize = 2;
/// Pakete, die gegenüber dem gerade gesprochenen als Stille gelten (-30 dB).
const QUIET: f32 = 0.001;

/// Was mit einem Stück Mikrofonton geschehen soll.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Talk {
    /// Nicht senden und sofort vergessen, etwa beim Stummschalten.
    Off,
    /// Keine Sprache erkannt. Bleibt als möglicher Vorlauf gespeichert.
    Pause,
    On,
}

pub struct Outgoing<'a> {
    pub seq: u32,
    pub count: u32,
    pub held: u8,
    /// Die Pakete `seq - 1` und `seq - 2`, leer, wenn es sie nicht gibt.
    pub previous: [&'a [u8]; 2],
    /// Leer in einer Sprechpause.
    pub current: &'a [u8],
    /// Wann der Inhalt von `current` aufgenommen wurde (100 ns).
    pub captured: i64,
}

#[derive(Clone, Copy)]
struct Encoded {
    data: [u8; MAX_PACKET],
    len: usize,
}

pub struct Sender {
    encoder: VoiceEncoder,
    /// Ringpuffer mit Aufnahmezeit. Der neueste Eintrag steht vor `pos`.
    history: Box<[([f32; FRAME], i64); PREROLL]>,
    pos: usize,
    stored: usize,
    /// Das aktuelle und die beiden vorigen Pakete.
    packets: [Encoded; 3],
    seq: u32,
    count: u32,
    /// Pakete seit dem Ende der Sprache, `None`, solange gesprochen wird.
    quiet: Option<u32>,
}

impl Sender {
    pub fn new(encoder: VoiceEncoder) -> Self {
        Self {
            encoder,
            history: Box::new([([0.0; FRAME], 0); PREROLL]),
            pos: 0,
            stored: 0,
            packets: [Encoded {
                data: [0; MAX_PACKET],
                len: 0,
            }; 3],
            seq: 0,
            count: 0,
            quiet: Some(0),
        }
    }

    pub fn is_talking(&self) -> bool {
        self.quiet.is_none()
    }

    /// Verarbeitet 10 ms. `captured`: Aufnahmezeit des ersten Samples in 100 ns.
    pub fn push(
        &mut self,
        pcm: &mut [f32; FRAME],
        captured: i64,
        talk: Talk,
        send: &mut impl FnMut(Outgoing),
    ) -> Result<(), Error> {
        let result = match (self.quiet, talk) {
            (None, Talk::On) => self.speak(pcm, captured, self.seq, 0, send),
            (None, _) => {
                fade(pcm, |t| 1.0 - t);
                self.quiet = Some(0);
                self.stored = 0;
                self.speak(pcm, captured, self.seq, 0, send)
            }
            (Some(_), Talk::On) => self.begin(pcm, captured, send),
            (Some(quiet), _) => {
                match talk {
                    Talk::Pause => self.store(pcm, captured),
                    _ => self.stored = 0,
                }
                self.quiet = Some(quiet.wrapping_add(1));
                self.packets.rotate_right(1);
                self.packets[0].len = 0;
                // Die ersten beiden wiederholen das Ende der Sprache.
                if quiet < 2 || quiet.is_multiple_of(PAUSE_INTERVAL) {
                    self.emit(captured, self.seq, 0, send);
                }
                Ok(())
            }
        };
        self.seq = self.seq.wrapping_add(1);
        result
    }

    /// Die Sprache setzt ein: zuerst den Vorlauf senden.
    fn begin(
        &mut self,
        pcm: &mut [f32; FRAME],
        captured: i64,
        send: &mut impl FnMut(Outgoing),
    ) -> Result<(), Error> {
        self.quiet = None;
        self.encoder.reset()?;
        self.packets.iter_mut().for_each(|p| p.len = 0);
        // Was noch still ist, nicht mitsenden. Der Empfänger muss den Vorlauf ja aufholen.
        let at = |back: usize| (self.pos + PREROLL - back) % PREROLL;
        let energies = (1..=self.stored).map(|back| energy(&self.history[at(back)].0));
        let limit = energies.clone().fold(energy(pcm), f32::max) * QUIET;
        let audible = energies.enumerate().filter(|(_, e)| *e > limit).last();
        let mut held = audible.map_or(0, |(i, _)| i + 1 + LEAD).min(self.stored);
        self.stored = 0;

        let mut first = true;
        while held > 0 {
            let (mut old, captured) = self.history[(self.pos + PREROLL - held) % PREROLL];
            if std::mem::take(&mut first) {
                fade(&mut old, |t| t);
            }
            let seq = self.seq.wrapping_sub(held as u32);
            self.speak(&old, captured, seq, held as u8, send)?;
            held -= 1;
        }
        if first {
            fade(pcm, |t| t);
        }
        self.speak(pcm, captured, self.seq, 0, send)
    }

    fn store(&mut self, pcm: &[f32; FRAME], captured: i64) {
        self.history[self.pos] = (*pcm, captured);
        self.pos = (self.pos + 1) % PREROLL;
        self.stored = (self.stored + 1).min(PREROLL);
    }

    fn speak(
        &mut self,
        pcm: &[f32; FRAME],
        captured: i64,
        seq: u32,
        held: u8,
        send: &mut impl FnMut(Outgoing),
    ) -> Result<(), Error> {
        self.packets.rotate_right(1);
        let packet = &mut self.packets[0];
        packet.len = self.encoder.encode(pcm, &mut packet.data)?;
        self.emit(captured, seq, held, send);
        Ok(())
    }

    fn emit(&mut self, captured: i64, seq: u32, held: u8, send: &mut impl FnMut(Outgoing)) {
        let [current, first, second] = self.packets.each_ref().map(|p| &p.data[..p.len]);
        send(Outgoing {
            seq,
            count: self.count,
            held,
            previous: [first, second],
            current,
            captured,
        });
        self.count = self.count.wrapping_add(1);
    }
}

fn energy(pcm: &[f32; FRAME]) -> f32 {
    pcm.iter().map(|s| s * s).sum()
}

/// Ein- oder ausblenden, sonst knackt es am Übergang zur Stille.
fn fade(pcm: &mut [f32; FRAME], gain: impl Fn(f32) -> f32) {
    for (i, s) in pcm.iter_mut().enumerate() {
        *s *= gain(i as f32 / FRAME as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jitter::JitterBuffer;
    use crate::receiver::{Arrived, Receiver};
    use rtrb::RingBuffer;

    const FRAME_HNS: i64 = 100_000;

    /// Lauter Ton, dessen Tonhöhe verrät, wann er aufgenommen wurde.
    fn tone(frame: usize) -> [f32; FRAME] {
        std::array::from_fn(|i| {
            let t = (frame * FRAME + i) as f32 / 48_000.0;
            (t * 200.0 * std::f32::consts::TAU).sin() * 0.3
        })
    }

    fn sender() -> Sender {
        Sender::new(VoiceEncoder::new(64_000).unwrap())
    }

    /// Nummer, zurückgehalten, Längen größer null.
    type Sent = (u32, u8, [bool; 3]);

    fn collect(frames: impl IntoIterator<Item = (bool, Talk)>) -> Vec<Sent> {
        let (mut s, mut sent) = (sender(), Vec::new());
        for (n, (loud, talk)) in frames.into_iter().enumerate() {
            let mut pcm = if loud { tone(n) } else { [0.0; FRAME] };
            s.push(&mut pcm, n as i64, talk, &mut |o| {
                assert_eq!(o.count as usize, sent.len());
                assert_eq!(o.captured, o.seq as i64);
                let used = [o.current, o.previous[0], o.previous[1]].map(|p| !p.is_empty());
                sent.push((o.seq, o.held, used));
            })
            .unwrap();
        }
        sent
    }

    #[test]
    fn preroll_starts_shortly_before_the_first_sound() {
        // Ab 40 laut, erkannt ab 45.
        let sent = collect((0..46).map(|n| (n >= 40, if n < 45 { Talk::Pause } else { Talk::On })));
        let speech: Vec<_> = sent.iter().filter(|s| s.2[0]).collect();
        let expected: Vec<_> = (38..=45).map(|n| (n, 45 - n as u8)).collect();
        assert_eq!(
            speech.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(speech[0].2, [true, false, false]);
        assert_eq!(speech[2].2, [true, true, true]);
    }

    #[test]
    fn pause_repeats_the_end_and_then_only_shows_life() {
        let sent = collect((0..100).map(|n| (true, if n < 50 { Talk::On } else { Talk::Off })));
        // 50 ist das ausgeblendete Ende.
        assert_eq!(sent[50], (50, 0, [true, true, true]));
        assert_eq!(sent[51], (51, 0, [false, true, true]));
        assert_eq!(sent[52], (52, 0, [false, false, true]));
        let rest: Vec<_> = sent[53..].iter().map(|s| s.0).collect();
        assert_eq!(rest, [61, 71, 81, 91]);
    }

    #[test]
    fn nothing_said_while_muted_is_sent_later() {
        let sent = collect((0..60).map(|n| (true, if n < 50 { Talk::Off } else { Talk::On })));
        assert_eq!(sent.iter().find(|s| s.2[0]).unwrap().0, 50);
    }

    /// Ankunft, Alter, Pakete, Nummer, Zähler, zurückgehalten.
    type Flying = (i64, i64, Vec<u8>, [Vec<u8>; 2], u32, u32, u8);

    /// Sprechen mit Pausen über eine Leitung mit Verlusten und Schwankung.
    #[test]
    fn talk_spurts_arrive_complete_and_on_time() {
        talk_spurts(tone);
    }

    /// Zischlaute und Geräusche wiederholen sich nicht. Trotzdem muss der Vorlauf aufgeholt
    /// werden.
    #[test]
    fn noisy_spurts_arrive_on_time() {
        let mut random = 99u32;
        talk_spurts(|_| {
            std::array::from_fn(|_| {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                (random as f32 / u32::MAX as f32 - 0.5) * 0.4
            })
        });
    }

    fn talk_spurts(mut sound: impl FnMut(usize) -> [f32; FRAME]) {
        let (tx, rx) = RingBuffer::new(256);
        let mut receiver = Receiver::new(tx);
        receiver.reset();
        let mut buffer = JitterBuffer::new(rx).unwrap();
        let mut s = sender();
        let mut flying: Vec<Flying> = Vec::new();
        let mut random = 7u32;
        let mut below = |n: u32| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random % n
        };
        let (mut heard, mut longest, mut late) = (0, 0i64, Vec::new());
        for n in 0..6000i64 {
            let now = n * FRAME_HNS;
            // 2 s sprechen, 4 s Pause. Die Erkennung braucht 80 ms, hält danach 500 ms.
            let phase = n % 600;
            let mut pcm = if phase < 200 {
                sound(n as usize)
            } else {
                [0.0; FRAME]
            };
            let talk = if (8..250).contains(&phase) {
                Talk::On
            } else {
                Talk::Pause
            };
            s.push(&mut pcm, now, talk, &mut |o| {
                if below(100) >= 5 {
                    let arrival = now + 200_000 + below(200_000) as i64;
                    let previous = o.previous.map(<[u8]>::to_vec);
                    let age = arrival - o.captured;
                    flying.push((
                        arrival,
                        age,
                        o.current.to_vec(),
                        previous,
                        o.seq,
                        o.count,
                        o.held,
                    ));
                }
            })
            .unwrap();
            flying.sort_by_key(|f| f.0);
            while flying.first().is_some_and(|f| f.0 <= now) {
                let (arrival, age, current, previous, seq, count, held) = flying.remove(0);
                receiver.push(Arrived {
                    seq,
                    count,
                    held,
                    previous: [&previous[0], &previous[1]],
                    current: &current,
                    arrival,
                    age,
                });
            }
            let mut out = [0.0; FRAME];
            let playing = buffer.fill(&mut out, now, FRAME);
            let info = buffer.info();
            if playing && energy(&out) > 0.01 {
                heard += 1;
                // Eine Sekunde nach dem Einsetzen muss der Vorlauf aufgeholt sein.
                if (130..190).contains(&phase) {
                    late.push(info.delay_hns - info.target_hns);
                }
            }
            longest = longest.max(info.target_hns);
        }
        late.sort_unstable();
        let info = buffer.info();
        println!(
            "{heard} Pakete hörbar, {info:?}, Überschuss {:?}",
            late.last()
        );
        // Zehnmal 2 s, etwas kürzer durch das Aufholen am Anfang.
        assert!((1850..2020).contains(&heard), "{heard}");
        assert!(info.concealed < 20, "{info:?}");
        // Der Vorlauf darf nicht als Netzschwankung gelten.
        assert!(longest < 60 * 10_000, "{longest}");
        assert!(*late.last().unwrap() < 20 * 10_000, "{late:?}");
        let (lost, sent) = receiver.loss();
        assert!((3..8).contains(&(lost * 100 / sent)), "{lost} {sent}");
    }
}
