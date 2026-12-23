//! Einstellungsseite: Geräte, Sprechmodus, Filter und Vorschau des Mikrofons.

use std::sync::PoisonError;
use std::sync::atomic::Ordering::Relaxed;
use std::thread;
use std::time::Duration;

use audio::device::{self, Error, Kind};
use audio::mic::{Activation, MicSettings, Noise, THRESHOLDS};
use claudecord_client::call::available_devices;
use claudecord_client::engine::{Engine, SharedMic, dbfs};
use claudecord_client::keys::{self, Picked, Picker};
use claudecord_client::loopback::Loopback;
use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::MainWindow;
use crate::app::{App, with_app};

const ACTIVATIONS: [Activation; 3] = [Activation::Voice, Activation::Key, Activation::Always];
const NOISES: [Noise; 3] = [Noise::Off, Noise::Light, Noise::Strong];
/// So oft wird beim Festlegen der Sprechtaste nachgesehen. Auch kurzes Antippen zählt.
const PICK_INTERVAL: Duration = Duration::from_millis(15);

/// So oft wird die Pegelanzeige aufgefrischt, solange die Seite offen ist.
const METER_INTERVAL: Duration = Duration::from_millis(40);
/// So viel sinkt der Pegel höchstens pro Auffrischung, sonst flackert er.
const METER_FALL: f32 = 0.04;

/// Außerhalb eines Gesprächs läuft das Mikrofon nur für die Vorschau.
#[derive(Default)]
enum Preview {
    #[default]
    Off,
    Starting,
    On(Loopback),
    /// Erst nach einer Änderung wieder versuchen.
    Failed,
}

#[derive(Default)]
pub struct Preferences {
    /// Namen in der Reihenfolge der Auswahllisten, ohne den ersten Eintrag.
    inputs: Vec<String>,
    outputs: Vec<String>,
    preview: Preview,
    preview_mic: SharedMic,
    /// Sich selbst hören.
    audible: bool,
    level: f32,
    meter: Timer,
    picker: Option<Picker>,
    timer: Timer,
}

pub fn connect(ui: &MainWindow) {
    ui.on_open_settings(|| with_app(App::open_settings));
    ui.on_close_settings(|| with_app(App::close_settings));
    ui.on_pick_input(|i| {
        with_app(move |app| {
            app.settings.input = chosen(&app.preferences.inputs, i);
            app.devices_changed();
        })
    });
    ui.on_pick_output(|i| {
        with_app(move |app| {
            app.settings.output = chosen(&app.preferences.outputs, i);
            app.devices_changed();
        })
    });
    ui.on_pick_activation(|i| {
        with_app(move |app| {
            app.settings.mic.activation = ACTIVATIONS[i as usize % 3];
            app.stop_picking();
            app.mic_changed();
        })
    });
    ui.on_pick_noise(|i| {
        with_app(move |app| {
            app.settings.mic.noise = NOISES[i as usize % 3];
            app.mic_changed();
        })
    });
    ui.on_set_auto_gain(|on| {
        with_app(move |app| {
            app.settings.mic.auto_gain = on;
            app.mic_changed();
        })
    });
    ui.on_pick_key(|| {
        with_app(|app| {
            app.preferences.picker = Some(Picker::default());
            app.ui.set_picking(true);
            let poll = || with_app(App::poll_key);
            app.preferences
                .timer
                .start(TimerMode::Repeated, PICK_INTERVAL, poll);
        })
    });
    ui.on_toggle_test(|| {
        with_app(|app| {
            let audible = !app.preferences.audible;
            app.set_audible(audible);
            // Nach einem Fehler ist das zugleich ein neuer Versuch.
            if matches!(app.preferences.preview, Preview::Failed) {
                app.restart_preview();
            }
        })
    });
    ui.on_set_mic_volume(|percent| {
        with_app(move |app| {
            app.settings.mic.volume = percent.clamp(0, 300) as u16;
            app.apply_mic();
        })
    });
    ui.on_set_threshold(|level| {
        with_app(move |app| {
            let (min, max) = THRESHOLDS;
            app.settings.mic.threshold = level.clamp(min as i32, max as i32) as i8;
            app.apply_mic();
        })
    });
    ui.on_save_settings(|| with_app(|app| app.save_settings()));
}

impl App {
    fn open_settings(&mut self) {
        self.show_mic_settings();
        self.show_devices();
        self.ui.set_settings_error(Default::default());
        self.ui.set_settings_open(true);
        self.preferences
            .meter
            .start(TimerMode::Repeated, METER_INTERVAL, || {
                with_app(App::update_meter)
            });
        self.restart_preview();
        // In einem eigenen Thread, weil die Abfrage etwas dauert und Windows dafür einen
        // anderen COM-Modus braucht als für das Fenster.
        thread::spawn(|| {
            let names = |kind| device::list(kind).map(|l| l.into_iter().map(|d| d.0).collect());
            let found = names(Kind::Input).and_then(|i| Ok((i, names(Kind::Output)?)));
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| match found {
                    Ok((inputs, outputs)) => {
                        (app.preferences.inputs, app.preferences.outputs) = (inputs, outputs);
                        app.show_devices();
                    }
                    Err(e) => app.show_audio_error(&e),
                })
            });
        });
    }

    pub fn close_settings(&mut self) {
        self.ui.set_settings_open(false);
        self.stop_picking();
        self.preferences.meter.stop();
        self.stop_preview();
    }

    fn show_audio_error(&self, error: &Error) {
        let text = format!("Audio error: {error}");
        self.ui.set_settings_error(text.into());
    }

    fn show_devices(&mut self) {
        let (settings, lists) = (&self.settings, &mut self.preferences);
        let (inputs, input) = entries(&mut lists.inputs, &settings.input);
        let (outputs, output) = entries(&mut lists.outputs, &settings.output);
        self.ui.set_inputs(inputs);
        self.ui.set_outputs(outputs);
        self.ui.set_input(input);
        self.ui.set_output(output);
    }

    fn show_mic_settings(&self) {
        let (ui, mic) = (&self.ui, &self.settings.mic);
        let index = ACTIVATIONS.iter().position(|a| *a == mic.activation);
        ui.set_activation(index.unwrap_or(0) as i32);
        let index = NOISES.iter().position(|n| *n == mic.noise);
        ui.set_noise(index.unwrap_or(0) as i32);
        ui.set_auto_gain(mic.auto_gain);
        ui.set_mic_volume(mic.volume as i32);
        ui.set_threshold(mic.threshold as i32);
        ui.set_key(keys::name(mic.key).into());
    }

    /// Übernimmt geänderte Einstellungen des Mikrofons sofort und speichert sie.
    pub fn mic_changed(&mut self) {
        self.apply_mic();
        self.save_settings();
    }

    /// Ohne zu speichern, solange noch an einem Regler gezogen wird.
    fn apply_mic(&self) {
        let mic = self.settings.mic;
        self.with_session(|s| s.set_mic(mic));
        self.update_preview_mic();
        self.show_mic_settings();
    }

    fn update_preview_mic(&self) {
        let shared = &self.preferences.preview_mic;
        // Stummschalten gilt nur für das Gespräch.
        *shared.lock().unwrap_or_else(PoisonError::into_inner) = MicSettings {
            muted: false,
            ..self.settings.mic
        };
    }

    fn devices_changed(&mut self) {
        let (input, output) = (self.settings.input.clone(), self.settings.output.clone());
        (self.audio.input, self.audio.output) = (input.clone(), output.clone());
        self.with_session(|s| s.set_devices(input, output));
        self.show_devices();
        self.save_settings();
        self.restart_preview();
    }

    fn restart_preview(&mut self) {
        let audible = self.preferences.audible;
        self.stop_preview();
        self.set_audible(audible);
        self.show_preview();
    }

    /// Startet oder beendet die Vorschau, je nachdem, ob sie gerade gebraucht wird.
    pub fn show_preview(&mut self) {
        if self.state.voice().is_some() {
            return self.stop_preview();
        }
        if !self.ui.get_settings_open() || !matches!(self.preferences.preview, Preview::Off) {
            return;
        }
        self.update_preview_mic();
        self.preferences.preview = Preview::Starting;
        self.ui.set_settings_error(Default::default());
        let (audio, mic) = (self.audio.clone(), self.preferences.preview_mic.clone());
        thread::spawn(move || {
            let preview = available_devices(&audio);
            let preview = preview.and_then(|a| Loopback::start(&a, mic, 0, false));
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.preview_ready(preview));
            });
        });
    }

    fn preview_ready(&mut self, preview: Result<Loopback, Error>) {
        let expected = matches!(self.preferences.preview, Preview::Starting);
        match preview {
            // Inzwischen beendet oder schon durch einen neueren Start ersetzt.
            Ok(preview) if !expected => stop(preview),
            Ok(preview) => {
                preview.audible.store(self.preferences.audible, Relaxed);
                self.preferences.preview = Preview::On(preview);
            }
            Err(_) if !expected => {}
            Err(e) => {
                self.stop_preview();
                self.preferences.preview = Preview::Failed;
                self.show_audio_error(&e);
            }
        }
    }

    pub fn stop_preview(&mut self) {
        if let Preview::On(preview) = std::mem::take(&mut self.preferences.preview) {
            stop(preview);
        }
        self.set_audible(false);
    }

    fn set_audible(&mut self, audible: bool) {
        self.preferences.audible = audible;
        self.ui.set_testing(audible);
        if let Preview::On(preview) = &self.preferences.preview {
            preview.audible.store(audible, Relaxed);
        }
    }

    /// Zeigt den Pegel aus dem Gespräch oder aus der Vorschau.
    fn update_meter(&mut self) {
        let read = |engine: &Engine| (engine.take_mic_peak(), engine.is_talking());
        let preview = match &self.preferences.preview {
            Preview::On(preview) => Some(read(&preview.engine)),
            _ => None,
        };
        let call = self.session.as_ref().and_then(|session| {
            let call = session.call();
            call.as_ref().map(|call| read(call.engine()))
        });
        let (peak, talking) = call.or(preview).unwrap_or_default();
        let level = 1.0 + dbfs(peak * self.settings.mic.gain()) / 60.0;
        let shown = level.max(self.preferences.level - METER_FALL).max(0.0);
        self.preferences.level = shown;
        self.ui.set_level(shown);
        self.ui.set_talking(talking);
    }

    fn poll_key(&mut self) {
        let picked = self.preferences.picker.as_mut().and_then(Picker::poll);
        if let Some(picked) = picked {
            self.stop_picking();
            if let Picked::Key(key) = picked {
                self.settings.mic.key = key;
                self.mic_changed();
            }
        }
    }

    fn stop_picking(&mut self) {
        self.preferences.picker = None;
        self.preferences.timer.stop();
        self.ui.set_picking(false);
    }
}

/// Das Anhalten wartet auf die Audio-Threads, das soll das Fenster nicht aufhalten.
fn stop(preview: Loopback) {
    thread::spawn(move || preview.engine.stop());
}

fn chosen(names: &[String], index: i32) -> Option<String> {
    names.get(index.checked_sub(1)? as usize).cloned()
}

/// Einträge einer Auswahlliste und der gewählte. Ein gemerktes, aber gerade nicht
/// angeschlossenes Gerät bleibt wählbar.
fn entries(names: &mut Vec<String>, chosen: &Option<String>) -> (ModelRc<SharedString>, i32) {
    if let Some(name) = chosen
        && !names.contains(name)
    {
        names.push(name.clone());
    }
    let index = chosen
        .as_ref()
        .and_then(|c| names.iter().position(|n| n == c));
    let standard = SharedString::from("Windows default device");
    let all = std::iter::once(standard).chain(names.iter().map(SharedString::from));
    let model = VecModel::from(all.collect::<Vec<_>>());
    (ModelRc::new(model), index.map_or(0, |i| i as i32 + 1))
}
