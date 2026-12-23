//! Bereitet das Mikrofon auf: Rauschfilter, Pegelanpassung und Spracherkennung.

use serde::{Deserialize, Serialize};
use sonora::config::{
    AdaptiveDigital, GainController2, HighPassFilter, MaxProcessingRate, NoiseSuppression,
    NoiseSuppressionLevel, Pipeline,
};
use sonora::{AudioProcessing, Config, StreamConfig};
use sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper;

use crate::sender::Talk;
use crate::{FRAME, SAMPLE_RATE, limit, samples_to_hns};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Noise {
    Off,
    /// Etwa 12 dB weniger Rauschen, die Stimme bleibt praktisch unverändert.
    #[default]
    Light,
    /// Etwa 21 dB.
    Strong,
}

/// Wann gesendet wird.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Activation {
    /// Wenn jemand spricht.
    #[default]
    Voice,
    /// Solange eine Taste gedrückt ist.
    Key,
    Always,
}

/// Einstellungen, die sich im laufenden Gespräch ändern dürfen.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MicSettings {
    #[serde(skip)]
    pub muted: bool,
    pub activation: Activation,
    /// Taste zum Sprechen, als virtueller Tastencode von Windows.
    pub key: u16,
    pub noise: Noise,
    pub auto_gain: bool,
    /// Lautstärke des Mikrofons in Prozent. Kommt zur Pegelanpassung noch dazu.
    pub volume: u16,
    /// Leiseres gilt nie als Sprache, in dBFS (Spitzenwert, `volume` eingerechnet).
    pub threshold: i8,
}

/// Bereich, in dem die Schwelle sinnvoll ist.
pub const THRESHOLDS: (i8, i8) = (-60, 0);

impl MicSettings {
    pub fn gain(&self) -> f32 {
        self.volume as f32 / 100.0
    }
}

impl Default for MicSettings {
    fn default() -> Self {
        Self {
            muted: false,
            activation: Activation::default(),
            key: 0xA3, // Strg rechts
            noise: Noise::default(),
            auto_gain: true,
            volume: 100,
            threshold: -50,
        }
    }
}

/// Ab dieser Wahrscheinlichkeit beginnt Sprache, und bis hierhin dauert sie an.
const BEGIN: f32 = 0.5;
const CONTINUE: f32 = 0.3;
/// Unter dieser Schwelle wird auch die Erkennung selbst empfindlicher, bis zu `EAGER`.
const EAGER_BELOW: f32 = -50.0;
const EAGER: f32 = 0.2;
/// Mitten im Satz darf es so viel leiser werden als am Anfang, in dB.
const HYSTERESIS: f32 = 10.0;
/// So lange wird nach dem letzten Wort noch gesendet, in Paketen.
const VOICE_HOLD: u32 = 50;
/// Wer die Taste etwas zu früh loslässt, soll nicht abgeschnitten werden.
const KEY_HOLD: u32 = 15;
/// Verzögerung der Aufbereitung in Samples, gemessen. Mit und ohne Rauschfilter.
const DELAY_NOISE: u64 = 463;
const DELAY_PLAIN: u64 = 175;

pub struct Mic {
    settings: MicSettings,
    /// Fehlt, wenn Filter und Pegelanpassung aus sind.
    processing: Option<AudioProcessing>,
    detector: VoiceActivityDetectorWrapper,
    /// So viele Pakete lang wird noch gesendet.
    hold: u32,
    /// Zuletzt benutzte Lautstärke.
    gain: f32,
}

impl Mic {
    pub fn new(settings: MicSettings) -> Self {
        let backend = sonora_simd::detect_backend();
        Self {
            settings,
            processing: build(settings),
            detector: VoiceActivityDetectorWrapper::new(backend, SAMPLE_RATE as i32),
            hold: 0,
            gain: settings.gain(),
        }
    }

    /// Nur wenn sich Filter oder Pegelanpassung ändern, wird Speicher angelegt.
    pub fn apply(&mut self, new: MicSettings) {
        let old = std::mem::replace(&mut self.settings, new);
        if (old.noise, old.auto_gain) != (new.noise, new.auto_gain) {
            self.processing = build(new);
        }
        if old.activation != new.activation {
            self.hold = 0;
        }
    }

    /// Um so viel hinkt das Ergebnis von `process` der Eingabe hinterher, in 100 ns.
    pub fn delay(&self) -> i64 {
        samples_to_hns(match (&self.processing, self.settings.noise) {
            (None, _) => 0,
            (Some(_), Noise::Off) => DELAY_PLAIN,
            (Some(_), _) => DELAY_NOISE,
        })
    }

    /// Bereitet 10 ms auf und entscheidet, ob sie gesendet werden.
    /// `pressed`: ob die Sprechtaste gedrückt ist.
    pub fn process(&mut self, pcm: &mut [f32; FRAME], pressed: bool) -> Talk {
        let peak = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs())) * self.settings.gain();
        let speech = match self.settings.activation {
            // Vor dem Filter, das spart 10 ms.
            Activation::Voice => self.detector.analyze(&pcm.map(|s| s * 32768.0)),
            _ => 0.0,
        };
        if let Some(processing) = &mut self.processing {
            let input = *pcm;
            // Kann bei passender Paketgröße nicht fehlschlagen.
            if processing
                .process_capture_f32(&[&input], &mut [&mut pcm[..]])
                .is_err()
            {
                *pcm = input;
            }
        }
        // Gleitend, ein Sprung würde knacken.
        let step = (self.settings.gain() - self.gain) / FRAME as f32;
        if step != 0.0 || self.gain != 1.0 {
            for s in pcm {
                self.gain += step;
                *s = limit(*s * self.gain);
            }
            self.gain = self.settings.gain();
        }
        self.decide(speech, 20.0 * peak.max(1e-6).log10(), pressed)
    }

    /// `speech`: Wahrscheinlichkeit für Sprache. `level`: Pegel in dBFS.
    fn decide(&mut self, speech: f32, level: f32, pressed: bool) -> Talk {
        if self.settings.muted {
            self.hold = 0;
            return Talk::Off;
        }
        let (active, hold, idle) = match self.settings.activation {
            Activation::Always => return Talk::On,
            Activation::Key => (pressed, KEY_HOLD, Talk::Off),
            Activation::Voice => {
                let threshold = self.settings.threshold as f32;
                let range = EAGER_BELOW - THRESHOLDS.0 as f32;
                let strict = ((threshold - THRESHOLDS.0 as f32) / range).clamp(0.0, 1.0);
                let begin = EAGER + (BEGIN - EAGER) * strict;
                let active = match self.hold {
                    0 => speech > begin && level >= threshold,
                    _ => speech > begin.min(CONTINUE) && level >= threshold - HYSTERESIS,
                };
                (active, VOICE_HOLD, Talk::Pause)
            }
        };
        self.hold = if active {
            hold
        } else {
            self.hold.saturating_sub(1)
        };
        if self.hold > 0 { Talk::On } else { idle }
    }
}

fn build(settings: MicSettings) -> Option<AudioProcessing> {
    let level = match settings.noise {
        Noise::Off => None,
        Noise::Light => Some(NoiseSuppressionLevel::Moderate),
        Noise::Strong => Some(NoiseSuppressionLevel::VeryHigh),
    };
    if level.is_none() && !settings.auto_gain {
        return None;
    }
    let config = Config {
        pipeline: Pipeline {
            maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
            ..Default::default()
        },
        high_pass_filter: Some(HighPassFilter::default()),
        noise_suppression: level.map(|level| NoiseSuppression {
            level,
            ..Default::default()
        }),
        gain_controller2: settings.auto_gain.then(|| GainController2 {
            adaptive_digital: Some(AdaptiveDigital {
                // Mehr würde vor allem Hintergrundgeräusche hervorholen.
                max_gain_db: 24.0,
                initial_gain_db: 6.0,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let stream = StreamConfig::new(SAMPLE_RATE as u32, 1);
    let builder = AudioProcessing::builder().config(config);
    Some(builder.capture_config(stream).render_config(stream).build())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mic(activation: Activation) -> Mic {
        Mic::new(MicSettings {
            activation,
            ..Default::default()
        })
    }

    fn noise(seed: &mut u32, level: f32) -> [f32; FRAME] {
        std::array::from_fn(|_| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            (*seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * level
        })
    }

    #[test]
    fn noise_is_reduced_and_not_taken_for_speech() {
        for (level, wanted_db) in [(Noise::Light, 9.0), (Noise::Strong, 16.0)] {
            let mut mic = Mic::new(MicSettings {
                noise: level,
                auto_gain: false,
                ..Default::default()
            });
            let (mut seed, mut before, mut after) = (1, 0.0, 0.0);
            for n in 0..500 {
                let input = noise(&mut seed, 0.01);
                let mut pcm = input;
                let talk = mic.process(&mut pcm, false);
                if n > 200 {
                    assert_eq!(talk, Talk::Pause);
                    before += input.iter().map(|s| s * s).sum::<f32>();
                    after += pcm.iter().map(|s| s * s).sum::<f32>();
                }
            }
            let reduction = 10.0 * (before / after).log10();
            assert!(reduction > wanted_db, "{level:?}: {reduction}");
        }
    }

    #[test]
    fn everything_off_changes_nothing() {
        let mut mic = Mic::new(MicSettings {
            noise: Noise::Off,
            auto_gain: false,
            activation: Activation::Always,
            ..Default::default()
        });
        let input = noise(&mut 5, 0.3);
        let mut pcm = input;
        assert_eq!(mic.process(&mut pcm, false), Talk::On);
        assert_eq!((pcm, mic.delay()), (input, 0));
    }

    #[test]
    fn voice_holds_through_short_gaps() {
        let mut mic = mic(Activation::Voice);
        assert_eq!(mic.decide(0.4, -20.0, false), Talk::Pause);
        assert_eq!(mic.decide(0.6, -20.0, false), Talk::On);
        assert_eq!(mic.decide(0.4, -20.0, false), Talk::On);
        for _ in 1..VOICE_HOLD {
            assert_eq!(mic.decide(0.0, -20.0, false), Talk::On);
        }
        assert_eq!(mic.decide(0.0, -20.0, false), Talk::Pause);
    }

    #[test]
    fn key_and_mute_decide_alone() {
        let mut mic = mic(Activation::Key);
        assert_eq!(mic.decide(1.0, -20.0, false), Talk::Off);
        assert_eq!(mic.decide(0.0, -20.0, true), Talk::On);
        for _ in 1..KEY_HOLD {
            assert_eq!(mic.decide(0.0, -20.0, false), Talk::On);
        }
        assert_eq!(mic.decide(0.0, -20.0, false), Talk::Off);
        mic.decide(0.0, -20.0, true);
        mic.apply(MicSettings {
            muted: true,
            ..mic.settings
        });
        assert_eq!(mic.decide(1.0, -20.0, true), Talk::Off);
    }

    #[test]
    fn threshold_rejects_quiet_speech() {
        let mut mic = mic(Activation::Voice);
        mic.settings.threshold = -30;
        assert_eq!(mic.decide(0.9, -35.0, false), Talk::Pause);
        assert_eq!(mic.decide(0.9, -29.0, false), Talk::On);
        // Im Satz zählen auch leisere Silben, Hintergrundstimmen aber nicht.
        mic.decide(0.9, -39.0, false);
        assert_eq!(mic.hold, VOICE_HOLD);
        mic.decide(0.9, -41.0, false);
        assert_eq!(mic.hold, VOICE_HOLD - 1);
        // Lautes, das keine Sprache ist, zählt nie.
        mic.hold = 0;
        assert_eq!(mic.decide(0.1, -5.0, false), Talk::Pause);
        // Ganz unten genügt auch ein vager Verdacht.
        assert_eq!(mic.decide(0.3, -20.0, false), Talk::Pause);
        mic.settings.threshold = THRESHOLDS.0;
        assert_eq!(mic.decide(0.3, -20.0, false), Talk::On);
    }

    #[test]
    fn volume_scales_and_never_clips() {
        let mut mic = Mic::new(MicSettings {
            noise: Noise::Off,
            auto_gain: false,
            activation: Activation::Always,
            volume: 200,
            ..Default::default()
        });
        let mut pcm = [0.3; FRAME];
        mic.process(&mut pcm, false);
        assert!(pcm.iter().all(|s| (s - 0.6).abs() < 1e-6));
        let mut pcm = [0.9; FRAME];
        mic.process(&mut pcm, false);
        assert!(pcm.iter().all(|s| (0.9..=1.0).contains(s)));
        mic.apply(MicSettings {
            volume: 0,
            ..mic.settings
        });
        let mut pcm = [0.3; FRAME];
        mic.process(&mut pcm, false);
        let mut pcm = [0.3; FRAME];
        mic.process(&mut pcm, false);
        assert_eq!(pcm, [0.0; FRAME]);
    }
}
