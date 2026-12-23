//! Audio-Teil des Clients: Aufnahme-Thread → Codec-Thread → `send`, und Wiedergabe.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audio::codec::{self, VoiceEncoder};
use audio::device::{self, Error, Stream};
use audio::mic::{Activation, Mic, MicSettings};
use audio::mixer::{Mixer, SlotStats};
use audio::sender::{Outgoing, Sender};
use audio::{FRAME, SAMPLE_RATE, samples_to_hns};
use rtrb::{Consumer, RingBuffer};

use crate::{AudioOptions, keys};

/// Einstellungen des Mikrofons. Gelten sofort, auch im laufenden Gespräch.
pub type SharedMic = Arc<Mutex<MicSettings>>;

#[derive(Default)]
struct MicStats {
    /// Zeitpunkt, zu dem Sample 0 aufgenommen wurde (100 ns).
    origin: AtomicI64,
    peak: AtomicU32,
    sent: AtomicU64,
    talking: AtomicBool,
}

pub struct Engine {
    input: Stream,
    output: Stream,
    codec: JoinHandle<Result<(), codec::Error>>,
    mic: Arc<MicStats>,
    stop: Arc<AtomicBool>,
}

impl Engine {
    /// `send` läuft im Codec-Thread und darf kurz blockieren.
    pub fn start(
        o: &AudioOptions,
        mut mixer: Mixer,
        settings: SharedMic,
        send: impl FnMut(Outgoing) + Send + 'static,
    ) -> Result<Self, Error> {
        let silent = o.silent;
        let output = device::render(o.output.clone(), move |out, play_time| {
            mixer.fill(out, device::now_hns(), play_time);
            if silent {
                out.fill(0.0);
            }
        })?;

        let stop = Arc::new(AtomicBool::new(false));
        let mic = Arc::new(MicStats::default());
        let (mut mic_tx, mic_rx) = RingBuffer::new(SAMPLE_RATE / 5);
        let encoder = VoiceEncoder::new(o.bitrate_kbps * 1000)?;
        let codec = {
            let (mic, stop) = (mic.clone(), stop.clone());
            thread::Builder::new()
                .name("codec".into())
                .spawn(move || encode(encoder, mic_rx, send, &mic, &settings, &stop))?
        };

        let (m, codec_thread) = (mic.clone(), codec.thread().clone());
        let mut pushed = 0;
        let input = device::capture(o.input.clone(), move |samples, time| {
            // Voll ist der Puffer nur, wenn der Codec-Thread steht.
            if mic_tx.push_entire_slice(samples).is_err() {
                return;
            }
            if let Some(time) = time {
                m.origin.store(time - samples_to_hns(pushed), Relaxed);
            }
            pushed += samples.len() as u64;
            let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            // Bei positiven f32 ist die Bitfolge genauso geordnet wie der Wert.
            m.peak.fetch_max(peak.to_bits(), Relaxed);
            codec_thread.unpark();
        });
        let input = input.inspect_err(|_| stop.store(true, Relaxed))?;

        Ok(Self {
            input,
            output,
            codec,
            mic,
            stop,
        })
    }

    /// Namen von Mikrofon und Ausgabegerät.
    pub fn devices(&self) -> (&str, &str) {
        (&self.input.device_name, &self.output.device_name)
    }

    /// Höchster Pegel des Mikrofons seit dem letzten Aufruf.
    pub fn take_mic_peak(&self) -> f32 {
        f32::from_bits(self.mic.peak.swap(0, Relaxed))
    }

    /// Ob gerade Sprache gesendet wird.
    pub fn is_talking(&self) -> bool {
        self.mic.talking.load(Relaxed)
    }

    pub fn is_running(&self) -> bool {
        self.input.is_running() && self.output.is_running() && !self.codec.is_finished()
    }

    pub fn stop(self) -> Result<(), Error> {
        self.stop.store(true, Relaxed);
        self.codec.thread().unpark();
        self.input.stop()?;
        self.output.stop()?;
        self.codec
            .join()
            .map_err(|_| "The codec thread crashed")??;
        Ok(())
    }

    /// Aussetzer der Ausgabe seit dem Start.
    pub fn glitches(&self) -> u32 {
        self.output.glitches()
    }

    /// Mikrofon und CPU als Text. Setzt den Spitzenpegel zurück.
    pub fn describe(&self, meter: &Meter) -> String {
        format!(
            "Mikrofon {:.0} dBFS | gesendet {} | Aussetzer {} | CPU {:.1} % eines Kerns",
            dbfs(self.take_mic_peak()),
            self.mic.sent.load(Relaxed),
            self.output.glitches(),
            meter.cpu_percent(),
        )
    }
}

fn encode(
    mut encoder: VoiceEncoder,
    mut input: Consumer<f32>,
    mut send: impl FnMut(Outgoing),
    stats: &MicStats,
    settings: &Mutex<MicSettings>,
    stop: &AtomicBool,
) -> Result<(), codec::Error> {
    let look_ahead = samples_to_hns(encoder.look_ahead()? as u64);
    let mut sender = Sender::new(encoder);
    let current = || *settings.lock().expect("Einstellungen beschädigt");
    let mut mic = Mic::new(current());
    let mut pcm = [0.0; FRAME];
    let mut n = 0;
    while !stop.load(Relaxed) {
        if input.pop_entire_slice(&mut pcm).is_err() {
            thread::park_timeout(Duration::from_millis(100));
            continue;
        }
        let start = stats.origin.load(Relaxed) + samples_to_hns(n * FRAME as u64);
        n += 1;
        let settings = current();
        mic.apply(settings);
        let pressed = settings.activation == Activation::Key && keys::is_down(settings.key);
        let talk = mic.process(&mut pcm, pressed);
        let captured = start - mic.delay() - look_ahead;
        sender.push(&mut pcm, captured, talk, &mut |packet| {
            stats.sent.fetch_add(1, Relaxed);
            send(packet);
        })?;
        stats.talking.store(sender.is_talking(), Relaxed);
    }
    Ok(())
}

pub struct Meter {
    started: Instant,
    cycles: (u64, u64),
}

impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}

impl Meter {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            cycles: device::cpu_cycles(),
        }
    }

    pub fn elapsed(&self) -> String {
        format!("{:>4} s", self.started.elapsed().as_secs())
    }

    pub fn is_over(&self, seconds: Option<u32>) -> bool {
        seconds.is_some_and(|s| self.started.elapsed().as_secs() >= s as u64)
    }

    fn cpu_percent(&self) -> f64 {
        let (used, total) = device::cpu_cycles();
        (used - self.cycles.0) as f64 * 100.0 / (total - self.cycles.1) as f64
    }
}

/// Messwerte eines Sprechers als Text. `loss`: verlorene und gesendete Datagramme.
pub fn describe(s: &SlotStats, (lost, sent): (u64, u64)) -> String {
    let ms = |t: &AtomicI64| t.load(Relaxed) as f64 / 10_000.0;
    format!(
        "Verzögerung {:>5.1} ms | Puffer {:>4.1} (Ziel {:.1}) ms | {:.0} dBFS | \
         Verlust {lost} von {sent} | überbrückt {} angepasst {} übersprungen {}",
        ms(&s.latency),
        ms(&s.delay),
        ms(&s.target),
        dbfs(s.take_peak()),
        s.concealed.load(Relaxed),
        s.stretched.load(Relaxed),
        s.skipped.load(Relaxed),
    )
}

pub fn dbfs(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}
