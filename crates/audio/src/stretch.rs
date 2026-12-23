//! Kürzt oder verlängert Sprache um ein paar Millisekunden, ohne die Tonhöhe zu ändern.
//!
//! Dazu wird der Abstand gesucht, in dem sich das Signal wiederholt (bei Stimmen die
//! Grundperiode), und genau eine Periode weggelassen oder wiederholt.

use crate::FRAME;

/// So viele Samples am Stück werden zum Dehnen und Kürzen gebraucht (20 ms).
pub const BLOCK: usize = 2 * FRAME;

const OVERLAP: usize = 240;
const MIN_LAG: usize = 120;
/// Größte Änderung pro Aufruf (12,5 ms, eine Periode bei 80 Hz).
pub const MAX_LAG: usize = 600;

/// Leiser als etwa -60 dBFS: Dort hört man die Schnittstelle nicht.
const QUIET: f32 = 1e-6;

/// Entfernt bis zu `max_lag` Samples aus dem ersten Block von `buf`. Liefert die neue Länge.
/// `similarity`: verlangte Ähnlichkeit (0 bis 1) der Stellen, die verbunden werden.
pub fn shorten(buf: &mut [f32], max_lag: usize, similarity: f32) -> usize {
    let Some(lag) = find_lag(&buf[..BLOCK], max_lag, similarity) else {
        return BLOCK;
    };
    // Vom Anfang gleitend zu der Stelle eine Periode später.
    for i in 0..OVERLAP {
        buf[i] = fade(buf[i], buf[i + lag], i);
    }
    buf.copy_within(OVERLAP + lag..BLOCK, OVERLAP);
    BLOCK - lag
}

/// Verlängert den ersten Block von `buf` um bis zu `MAX_LAG` Samples. Liefert die neue Länge.
pub fn lengthen(buf: &mut [f32], similarity: f32) -> usize {
    let Some(lag) = find_lag(&buf[..BLOCK], MAX_LAG, similarity) else {
        return BLOCK;
    };
    // Eine Periode abspielen, dann gleitend zurück zum Anfang.
    let mut seam = [0.0; OVERLAP];
    for (i, s) in seam.iter_mut().enumerate() {
        *s = fade(buf[i + lag], buf[i], i);
    }
    buf.copy_within(OVERLAP..BLOCK, OVERLAP + lag);
    buf[lag..lag + OVERLAP].copy_from_slice(&seam);
    BLOCK + lag
}

fn fade(from: f32, to: f32, i: usize) -> f32 {
    let t = (i as f32 + 0.5) / OVERLAP as f32;
    from + (to - from) * t
}

fn find_lag(x: &[f32], max_lag: usize, similarity: f32) -> Option<usize> {
    let max_lag = max_lag.min(MAX_LAG);
    if max_lag < MIN_LAG {
        return None;
    }
    let start = &x[..OVERLAP];
    let start_energy = dot(start, start);
    let (mut best, mut best_score) = (MIN_LAG, f32::MIN);
    for lag in MIN_LAG..=max_lag {
        let other = &x[lag..lag + OVERLAP];
        let score = dot(start, other) / (start_energy * dot(other, other)).sqrt().max(1e-9);
        if score > best_score {
            (best, best_score) = (lag, score);
        }
    }
    let quiet = dot(x, x) / (x.len() as f32) < QUIET;
    (quiet || best_score >= similarity).then_some(best)
}

/// Skalarprodukt in Bahnen, damit der Compiler SIMD nutzen kann.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    for (a, b) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        for i in 0..8 {
            lanes[i] += a[i] * b[i];
        }
    }
    lanes.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// Klang mit Obertönen, Grundton 150 Hz (Periode 320 Samples).
    fn voice() -> Vec<f32> {
        let mut x: Vec<f32> = (0..BLOCK)
            .map(|i| {
                let p = i as f32 * 150.0 * TAU / 48_000.0;
                0.3 * p.sin() + 0.15 * (2.0 * p).sin() + 0.1 * (5.0 * p).cos()
            })
            .collect();
        x.resize(BLOCK + MAX_LAG, 0.0);
        x
    }

    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    #[test]
    fn whole_periods_without_clicks() {
        let original = voice();
        let step = max_step(&original[..BLOCK]);

        let mut short = original.clone();
        assert_eq!(shorten(&mut short, MAX_LAG, 0.9), BLOCK - 320);
        assert!(max_step(&short[..BLOCK - 320]) < step * 1.05);
        assert!((short[0] - original[0]).abs() < 0.01);
        assert_eq!(short[BLOCK - 321], original[BLOCK - 1]);

        let mut long = original.clone();
        assert_eq!(lengthen(&mut long, 0.9), BLOCK + 320);
        assert!(max_step(&long[..BLOCK + 320]) < step * 1.05);
        assert_eq!(long[0], original[0]);
        assert_eq!(long[BLOCK + 319], original[BLOCK - 1]);
    }

    #[test]
    fn noise_is_left_alone_unless_quiet() {
        let mut state = 1u32;
        let mut noise = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state as f32 / u32::MAX as f32 - 0.5
        };
        let mut loud: Vec<f32> = (0..BLOCK + MAX_LAG).map(|_| noise()).collect();
        assert_eq!(shorten(&mut loud, MAX_LAG, 0.85), BLOCK);
        let mut quiet: Vec<f32> = loud.iter().map(|s| s * 0.001).collect();
        assert!(shorten(&mut quiet, MAX_LAG, 0.85) < BLOCK);
    }

    #[test]
    fn respects_max_lag() {
        assert_eq!(shorten(&mut voice(), 200, 0.9), BLOCK);
        assert_eq!(shorten(&mut voice(), 50, 0.0), BLOCK);
    }
}
