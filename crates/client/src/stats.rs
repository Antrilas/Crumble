//! Messwerte der letzten Minute, eine Probe pro Sekunde.

use std::collections::VecDeque;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use protocol::PeerId;

use crate::call::Call;

const SECONDS: usize = 60;
/// Verlust in einer einzelnen Sekunde sagt zu wenig aus, darum gilt dieser Zeitraum als jetzt.
const SHORT: usize = 5;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Summary {
    pub now: f32,
    pub average: f32,
    pub worst: f32,
}

/// Ein schwankender Wert, etwa der Ping.
#[derive(Default)]
pub struct Series(VecDeque<f32>);

impl Series {
    pub fn push(&mut self, value: f32) {
        if self.0.len() == SECONDS {
            self.0.pop_front();
        }
        self.0.push_back(value);
    }

    pub fn summary(&self) -> Option<Summary> {
        Some(Summary {
            now: *self.0.back()?,
            average: self.0.iter().sum::<f32>() / self.0.len() as f32,
            worst: self.0.iter().copied().fold(0.0, f32::max),
        })
    }
}

/// Zähler, die nur wachsen: verlorene und insgesamt gesendete Pakete.
#[derive(Default)]
pub struct Losses(VecDeque<(u64, u64)>);

impl Losses {
    pub fn push(&mut self, lost: u64, sent: u64) {
        // Nach einem Neuaufbau der Verbindung zählt alles wieder von vorn.
        if self.0.back().is_some_and(|last| sent < last.1) {
            self.0.clear();
        }
        // Für eine Minute braucht es Anfang und Ende.
        if self.0.len() > SECONDS {
            self.0.pop_front();
        }
        self.0.push_back((lost, sent));
    }

    /// Verlorene und gesendete Pakete der letzten Minute.
    pub fn total(&self) -> (u64, u64) {
        self.between(0, self.0.len().saturating_sub(1))
    }

    /// Anteile in Prozent.
    pub fn summary(&self) -> Option<Summary> {
        let last = self.0.len().checked_sub(1).filter(|last| *last > 0)?;
        let percent = |(lost, sent): (u64, u64)| match sent {
            0 => 0.0,
            _ => lost as f32 * 100.0 / sent as f32,
        };
        let short = |end: usize| percent(self.between(end.saturating_sub(SHORT), end));
        Some(Summary {
            now: short(last),
            average: percent(self.total()),
            // Kürzere Abschnitte am Anfang würden einzelne Verluste aufblasen.
            worst: (SHORT.min(last)..=last).map(short).fold(0.0, f32::max),
        })
    }

    fn between(&self, from: usize, to: usize) -> (u64, u64) {
        let (Some(a), Some(b)) = (self.0.get(from), self.0.get(to)) else {
            return (0, 0);
        };
        // Verspätete Pakete gelten erst als verloren und dann doch nicht.
        (b.0.saturating_sub(a.0), b.1 - a.1)
    }
}

/// Die eigene Leitung zum Server.
#[derive(Debug, Clone, Copy)]
pub struct Line {
    pub ping: Duration,
    pub lost: u64,
    pub sent: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

/// Wie eine andere Person hier ankommt.
#[derive(Default)]
pub struct Speaker {
    pub id: PeerId,
    pub latency: Series,
    pub buffer: Series,
    pub losses: Losses,
    /// Überbrückte Lücken.
    pub concealed: Losses,
}

#[derive(Default)]
pub struct History {
    pub ping: Series,
    pub losses: Losses,
    /// Datenverkehr in kB/s, mit allem, was die Verbindung braucht.
    pub incoming: Series,
    pub outgoing: Series,
    last: Option<(Instant, Line)>,
    pub speakers: Vec<Speaker>,
    /// Aussetzer der eigenen Audioausgabe.
    pub glitches: Losses,
}

impl History {
    /// Nimmt eine Probe, gedacht für einmal pro Sekunde.
    pub fn sample(&mut self, line: Option<Line>, call: Option<&Call>) {
        match line {
            Some(line) => {
                self.ping.push(line.ping.as_secs_f32() * 1000.0);
                self.losses.push(line.lost, line.sent);
                self.measure_traffic(line);
            }
            None => {
                (self.ping, self.losses) = Default::default();
                (self.incoming, self.outgoing, self.last) = Default::default();
            }
        }
        let Some(call) = call else {
            self.speakers.clear();
            self.glitches = Losses::default();
            return;
        };
        self.glitches.push(call.engine().glitches() as u64, 0);
        self.speakers
            .retain(|s| call.speakers().any(|(id, ..)| id == s.id));
        for (id, stats, (lost, sent)) in call.speakers() {
            // Wer noch nichts gesendet hat, hat auch keine Messwerte.
            if sent == 0 {
                continue;
            }
            let i = match self.speakers.iter().position(|s| s.id == id) {
                Some(i) => i,
                None => {
                    self.speakers.push(Speaker {
                        id,
                        ..Speaker::default()
                    });
                    self.speakers.len() - 1
                }
            };
            let speaker = &mut self.speakers[i];
            let ms = |hns: i64| hns.max(0) as f32 / 10_000.0;
            speaker.latency.push(ms(stats.latency.load(Relaxed)));
            speaker.buffer.push(ms(stats.delay.load(Relaxed)));
            speaker.losses.push(lost, sent);
            let concealed = stats.concealed.load(Relaxed);
            speaker.concealed.push(concealed as u64, 0);
        }
    }

    fn measure_traffic(&mut self, line: Line) {
        let now = Instant::now();
        // Nach einem Neuaufbau der Verbindung zählt alles wieder von vorn.
        if let Some((then, last)) = self.last.replace((now, line))
            && let Some(bytes_in) = line.bytes_in.checked_sub(last.bytes_in)
            && let Some(bytes_out) = line.bytes_out.checked_sub(last.bytes_out)
        {
            let rate = |bytes| bytes as f32 / 1000.0 / (now - then).as_secs_f32();
            self.incoming.push(rate(bytes_in));
            self.outgoing.push(rate(bytes_out));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_cover_the_last_minute() {
        let mut series = Series::default();
        assert_eq!(series.summary(), None);
        series.push(900.0);
        (0..60).for_each(|n| series.push(if n < 30 { 10.0 } else { 20.0 }));
        let expected = Summary {
            now: 20.0,
            average: 15.0,
            worst: 20.0,
        };
        assert_eq!(series.summary(), Some(expected));
    }

    #[test]
    fn losses_are_weighted_by_packets() {
        let mut losses = Losses::default();
        losses.push(50, 1000);
        // Eine Probe allein sagt nichts über die Zeit davor.
        assert_eq!(losses.summary(), None);
        // 10 Sekunden je 100 Pakete, in Sekunde 3 gehen 20 verloren.
        for n in 1..=10 {
            losses.push(if n < 3 { 50 } else { 70 }, 1000 + n * 100);
        }
        assert_eq!(losses.total(), (20, 1000));
        let expected = Summary {
            now: 0.0,
            average: 2.0,
            worst: 4.0,
        };
        assert_eq!(losses.summary(), Some(expected));
        // Nach einer Minute ist es vergessen.
        (11..=70).for_each(|n| losses.push(70, 1000 + n * 100));
        assert_eq!(losses.total(), (0, 6000));
        // Neue Verbindung, und ein verspätetes Paket macht den Verlust kleiner.
        losses.push(3, 10);
        losses.push(2, 20);
        assert_eq!(losses.total(), (0, 10));
    }
}
