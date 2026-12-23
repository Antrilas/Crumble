//! Aufnahme, Wiedergabe, Opus und Puffer.
//!
//! Intern gilt überall: 48 kHz, mono, `f32`.

pub mod codec;
#[cfg(windows)]
pub mod device;
pub mod jitter;
pub mod mic;
pub mod mixer;
pub mod receiver;
pub mod sender;
pub mod stretch;

pub const SAMPLE_RATE: usize = 48_000;
/// Samples pro Opus-Paket (10 ms).
pub const FRAME: usize = SAMPLE_RATE / 100;

/// Dauer von `samples` in Einheiten von 100 ns, der Zeiteinheit von WASAPI.
pub fn samples_to_hns(samples: u64) -> i64 {
    // 10_000_000 / 48_000 = 625 / 3
    (samples * 625 / 3) as i64
}

/// Umkehrung von [`samples_to_hns`], abgerundet.
pub fn hns_to_samples(hns: i64) -> i64 {
    hns * 3 / 625
}

/// Lässt Werte bis 0,8 unverändert und biegt lautere weich auf höchstens 1.
pub(crate) fn limit(s: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let over = s.abs() - KNEE;
    if over <= 0.0 {
        return s;
    }
    (KNEE + (1.0 - KNEE) * (over / (1.0 - KNEE)).tanh()).copysign(s)
}
