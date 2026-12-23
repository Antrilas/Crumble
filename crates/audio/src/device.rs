//! WASAPI im Shared Mode, ereignisgesteuert. Windows wandelt Format und Abtastrate um.
//!
//! Jeder Stream läuft in einem eigenen Thread. Die übergebenen Callbacks laufen dort unter
//! Echtzeitbedingungen: keine Allokation, keine Locks, keine blockierenden Aufrufe.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

use wasapi::{
    AudioClient, Device, DeviceEnumerator, Direction, Handle, SampleType, StreamMode, WasapiError,
    WaveFormat, initialize_mta,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentProcess};
use windows::Win32::System::WindowsProgramming::QueryProcessCycleTime;
use windows::core::w;

use crate::{SAMPLE_RATE, hns_to_samples, samples_to_hns};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Input,
    Output,
}

impl Kind {
    fn direction(self) -> Direction {
        match self {
            Kind::Input => Direction::Capture,
            Kind::Output => Direction::Render,
        }
    }
}

/// Namen der aktiven Geräte, das Standardgerät ist markiert.
pub fn list(kind: Kind) -> Result<Vec<(String, bool)>, Error> {
    initialize_mta().ok()?;
    let devices = DeviceEnumerator::new()?;
    let default = devices
        .get_default_device(kind.direction())
        .and_then(|d| d.get_id())
        .ok();
    let all = devices.get_device_collection(kind.direction())?;
    (0..all.get_nbr_devices()?)
        .map(|i| {
            let d = all.get_device_at_index(i)?;
            Ok((d.get_friendlyname()?, Some(d.get_id()?) == default))
        })
        .collect()
}

/// Vom Prozess verbrauchte Taktzyklen und der Zykluszähler selbst. Das Verhältnis der
/// Zuwächse ist die Auslastung eines Kerns. `GetProcessTimes` zählt nur in Schritten von
/// 15 ms und liegt bei kurzen, regelmäßigen Aufgaben weit daneben.
pub fn cpu_cycles() -> (u64, u64) {
    let mut used = 0;
    // Kann für den eigenen Prozess nicht fehlschlagen.
    let _ = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut used) };
    (used, unsafe { std::arch::x86_64::_rdtsc() })
}

/// Ein laufender Audiostream. Beim Verwerfen wird er angehalten.
pub struct Stream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), Error>>>,
    pub device_name: String,
    glitches: Arc<AtomicU32>,
}

impl Stream {
    /// `false`, sobald der Stream beendet ist, zum Beispiel weil das Gerät entfernt wurde.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Wie oft die Ausgabe stillstand, weil Samples zu spät kamen. Bei der Aufnahme immer 0.
    pub fn glitches(&self) -> u32 {
        self.glitches.load(Ordering::Relaxed)
    }

    /// Hält den Stream an und liefert einen Fehler, falls er vorher abgebrochen ist.
    pub fn stop(mut self) -> Result<(), Error> {
        self.halt()
    }

    fn halt(&mut self) -> Result<(), Error> {
        self.stop.store(true, Ordering::Relaxed);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err("The audio thread crashed".into()),
            None => Ok(()),
        }
    }

    fn spawn(
        run: impl FnOnce(&AtomicBool, SyncSender<String>) -> Result<(), Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = sync_channel(1);
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || run(&flag, ready_tx))?;
        let mut stream = Self {
            stop,
            thread: Some(thread),
            device_name: String::new(),
            glitches: Arc::default(),
        };
        match ready_rx.recv() {
            Ok(name) => {
                stream.device_name = name;
                Ok(stream)
            }
            // Der Thread ist vor dem Start gescheitert und liefert den Grund.
            Err(_) => Err(stream
                .halt()
                .err()
                .unwrap_or_else(|| "The audio stream does not start".into())),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.halt();
    }
}

fn open(kind: Kind, name: Option<&str>) -> Result<(Device, AudioClient, Handle), Error> {
    initialize_mta().ok()?;
    let devices = DeviceEnumerator::new()?;
    let device = match name {
        None => devices.get_default_device(kind.direction())?,
        Some(wanted) => find(&devices, kind, wanted)?,
    };
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, 1, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        // 0: kleinster Puffer, den Windows zulässt.
        buffer_duration_hns: 0,
    };
    client.initialize_client(&format, kind.direction(), mode, None)?;
    let event = client.set_get_eventhandle()?;
    // Ohne die höhere Priorität läuft es auch, nur weniger robust.
    let mut task = 0;
    let _ = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) };
    Ok((device, client, event))
}

fn find(devices: &DeviceEnumerator, kind: Kind, wanted: &str) -> Result<Device, Error> {
    let wanted = wanted.to_lowercase();
    let all = devices.get_device_collection(kind.direction())?;
    let mut partial = None;
    for i in 0..all.get_nbr_devices()? {
        let device = all.get_device_at_index(i)?;
        let name = device.get_friendlyname()?.to_lowercase();
        if name == wanted {
            return Ok(device);
        }
        if partial.is_none() && name.contains(&wanted) {
            partial = Some(device);
        }
    }
    partial.ok_or_else(|| format!("No device with \"{wanted}\" in its name").into())
}

/// Auf das nächste Ereignis warten. Eine Zeitüberschreitung ist kein Fehler: Der folgende
/// Aufruf am Gerät meldet, falls es verschwunden ist.
fn wait(event: &Handle) -> Result<(), WasapiError> {
    match event.wait_for_event(200) {
        Err(WasapiError::EventTimeout) => Ok(()),
        other => other,
    }
}

fn as_bytes(samples: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(samples.as_ptr().cast(), size_of_val(samples)) }
}

fn as_bytes_mut(samples: &mut [f32]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(samples.as_mut_ptr().cast(), size_of_val(samples)) }
}

/// Startet die Aufnahme. `on_data` bekommt die Samples und den Zeitpunkt, zu dem das erste
/// aufgenommen wurde (QPC in 100 ns), sofern das Gerät ihn kennt.
pub fn capture(
    name: Option<String>,
    mut on_data: impl FnMut(&[f32], Option<i64>) + Send + 'static,
) -> Result<Stream, Error> {
    Stream::spawn(move |stop, ready| {
        let (device, client, event) = open(Kind::Input, name.as_deref())?;
        let capture = client.get_audiocaptureclient()?;
        let mut buffer = vec![0.0; client.get_buffer_size()? as usize];
        client.start_stream()?;
        let _ = ready.send(device.get_friendlyname()?);
        while !stop.load(Ordering::Relaxed) {
            wait(&event)?;
            while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
                let (frames, info) = capture.read_from_device(as_bytes_mut(&mut buffer))?;
                let time = (!info.flags.timestamp_error).then_some(info.timestamp as i64);
                on_data(&buffer[..frames as usize], time);
            }
        }
        client.stop_stream()?;
        Ok(())
    })
}

/// Startet die Wiedergabe. `on_data` füllt den Puffer und bekommt den Zeitpunkt, zu dem das
/// erste Sample zu hören sein wird (QPC in 100 ns), sobald er bekannt ist.
pub fn render(
    name: Option<String>,
    mut on_data: impl FnMut(&mut [f32], Option<i64>) + Send + 'static,
) -> Result<Stream, Error> {
    let glitches = Arc::new(AtomicU32::new(0));
    let counter = glitches.clone();
    let mut stream = Stream::spawn(move |stop, ready| {
        let (device, client, event) = open(Kind::Output, name.as_deref())?;
        let render = client.get_audiorenderclient()?;
        let clock = client.get_audioclock()?;
        let frequency = clock.get_frequency()?;
        let size = client.get_buffer_size()?;
        let period = hns_to_samples(client.get_device_period()?.0) as u32;
        let mut level = FillLevel::new(period, size);
        let mut buffer = vec![0.0f32; size as usize];
        // Beim Start muss etwas im Puffer sein, sonst beginnt der Stream mit einer Lücke.
        let mut written = level.current as u64;
        render.write_to_device(as_bytes(&buffer[..level.current as usize]), None)?;
        client.start_stream()?;
        let _ = ready.send(device.get_friendlyname()?);
        while !stop.load(Ordering::Relaxed) {
            wait(&event)?;
            let (position, at) = clock.get_position()?;
            let played_hns = (position as u128 * 10_000_000 / frequency as u128) as i64;
            // Wann Sample 0 gespielt worden wäre, wenn es nie eine Lücke gegeben hätte.
            let started = (position > 0).then(|| at as i64 - played_hns);
            if let Some(started) = started
                && level.update(started, at as i64)
            {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            let free = level.current.saturating_sub(client.get_current_padding()?) as usize;
            if free == 0 {
                continue;
            }
            let out = &mut buffer[..free];
            on_data(out, started.map(|s| s + samples_to_hns(written)));
            render.write_to_device(as_bytes(out), None)?;
            written += free as u64;
        }
        client.stop_stream()?;
        Ok(())
    })?;
    stream.glitches = glitches;
    Ok(stream)
}

/// Füllstand des Ausgabepuffers. Normal ist eine Periode plus 1 ms, das hält die Verzögerung
/// klein. Kommt der Thread einmal zu spät, wird eine Zeit lang der ganze Puffer genutzt.
struct FillLevel {
    current: u32,
    low: u32,
    high: u32,
    /// Geglätteter Startzeitpunkt. Springt er nach hinten, stand die Ausgabe still.
    started: Option<i64>,
    /// Bis dahin gilt der hohe Füllstand.
    until: i64,
    hold: i64,
}

impl FillLevel {
    const GLITCH: i64 = 20_000; // 2 ms
    const FIRST_HOLD: i64 = 300_000_000; // 30 s

    fn new(period: u32, size: u32) -> Self {
        let low = (period + SAMPLE_RATE as u32 / 1000).min(size);
        Self {
            current: low,
            low,
            high: size,
            started: None,
            until: 0,
            hold: Self::FIRST_HOLD,
        }
    }

    /// Liefert `true`, wenn es gerade einen Aussetzer gab.
    fn update(&mut self, started: i64, now: i64) -> bool {
        let smooth = *self.started.get_or_insert(started);
        let glitch = started - smooth > Self::GLITCH;
        if glitch {
            self.started = Some(started);
            self.current = self.high;
            self.until = now + self.hold;
            // Bei wiederholten Aussetzern immer länger auf der sicheren Seite bleiben.
            self.hold = self.hold.saturating_mul(2);
        } else {
            // Folgt der Abweichung zwischen Soundkarte und Systemuhr.
            self.started = Some(smooth + (started - smooth) / 64);
            if now >= self.until {
                self.current = self.low;
            }
        }
        glitch
    }
}

/// Aktuelle Zeit in der Zählung der Zeitstempel von `capture` und `render` (100 ns).
pub fn now_hns() -> i64 {
    let (mut count, mut frequency) = (0, 0);
    // Beide Aufrufe können ab Windows XP nicht fehlschlagen.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (count as i128 * 10_000_000 / frequency.max(1) as i128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_level_rises_after_glitch_and_returns() {
        const SECOND: i64 = 10_000_000;
        let mut level = FillLevel::new(480, 1056);
        // 200 ppm Abweichung der Soundkarte sind kein Aussetzer.
        let drift = |t: i64| t / 5000;
        for n in 0..6000 {
            let t = n * SECOND / 100;
            assert!(!level.update(drift(t), t));
        }
        assert_eq!(level.current, 528);
        let t = 60 * SECOND;
        assert!(level.update(drift(t) + 100_000, t));
        assert_eq!(level.current, 1056);
        assert!(!level.update(drift(t) + 100_000, t + 29 * SECOND));
        assert_eq!(level.current, 1056);
        assert!(!level.update(drift(t) + 100_000, t + 30 * SECOND));
        assert_eq!(level.current, 528);
    }
}
