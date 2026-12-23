//! Kurze Töne, wenn jemand den eigenen Voice-Channel betritt oder verlässt.

use std::f32::consts::TAU;
use std::thread;
use std::time::Duration;

use audio::SAMPLE_RATE;
use audio::device;

use crate::AudioOptions;
use crate::call::available_devices;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cue {
    Join,
    Leave,
}

const SECONDS: f32 = 0.42;
const SECOND_NOTE: f32 = 0.09;
const VOLUME: f32 = 0.13;

/// Läuft als eigene Ausgabe neben dem Gespräch, weil es beim Verlassen schon beendet ist.
pub fn play(cue: Cue, audio: &AudioOptions) {
    if audio.silent {
        return;
    }
    let audio = audio.clone();
    thread::spawn(move || {
        let samples = samples(cue);
        let mut position = 0;
        let Ok(audio) = available_devices(&audio) else {
            return;
        };
        let stream = device::render(audio.output, move |out, _| {
            let rest = &samples[position..];
            let count = rest.len().min(out.len());
            out[..count].copy_from_slice(&rest[..count]);
            out[count..].fill(0.0);
            position += count;
        });
        // Ohne Ausgabegerät gibt es eben keinen Ton.
        if let Ok(_stream) = stream {
            thread::sleep(Duration::from_secs_f32(SECONDS + 0.15));
        }
    });
}

/// Zwei weiche Töne, beim Beitreten aufwärts und beim Verlassen abwärts.
fn samples(cue: Cue) -> Vec<f32> {
    let notes = match cue {
        Cue::Join => [523.25, 783.99],
        Cue::Leave => [587.33, 392.0],
    };
    let count = (SECONDS * SAMPLE_RATE as f32) as usize;
    let note = |frequency: f32, t: f32| {
        if t < 0.0 {
            return 0.0;
        }
        let tone = (TAU * frequency * t).sin() + 0.25 * (TAU * 2.0 * frequency * t).sin();
        // Kurz ein- und langsam ausblenden, sonst knackt es.
        tone * (t / 0.005).min(1.0) * (-t * 13.0).exp()
    };
    let sample = |i| {
        let t = i as f32 / SAMPLE_RATE as f32;
        let end = ((SECONDS - t) / 0.03).min(1.0);
        VOLUME * end * (note(notes[0], t) + note(notes[1], t - SECOND_NOTE))
    };
    (0..count).map(sample).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_differ_and_neither_clip_nor_click() {
        assert_ne!(samples(Cue::Join), samples(Cue::Leave));
        for cue in [Cue::Join, Cue::Leave] {
            let samples = samples(cue);
            assert!(samples.iter().all(|s| s.abs() < 0.3));
            assert!(samples.windows(2).all(|w| (w[1] - w[0]).abs() < 0.05));
            assert!(samples[0].abs() < 0.001 && samples.last().unwrap().abs() < 0.001);
        }
    }
}
