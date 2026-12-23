//! Mikrofon → Opus → Kopfhörer, ohne Netzwerk. Zum Messen und für den Mikrofontest.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use audio::device::{self, Error};
use audio::mixer::{Mixer, Stats};
use audio::receiver::{Arrived, Receiver};

use crate::engine::{Engine, Meter, SharedMic, describe};
use crate::{AudioOptions, Random};

pub struct Loopback {
    pub engine: Engine,
    /// Ob man sich hört. Aus bleibt nur die Pegelanzeige.
    pub audible: Arc<AtomicBool>,
    receiver: Arc<Mutex<Receiver>>,
    stats: Stats,
}

impl Loopback {
    pub fn start(
        o: &AudioOptions,
        mic: SharedMic,
        loss_percent: u32,
        audible: bool,
    ) -> Result<Self, Error> {
        let audible = Arc::new(AtomicBool::new(audible));
        let on = audible.clone();
        let (mixer, mut receivers, stats) = Mixer::new()?;
        let mut receiver = receivers.swap_remove(0);
        receiver.reset();
        let receiver = Arc::new(Mutex::new(receiver));
        let r = receiver.clone();
        let mut random = Random::SEEDED;
        let engine = Engine::start(o, mixer, mic, move |p| {
            if on.load(Relaxed) && random.below(100) >= loss_percent {
                let arrival = device::now_hns();
                let mut r = r.lock().expect("Empfänger beschädigt");
                r.push(Arrived {
                    seq: p.seq,
                    count: p.count,
                    held: p.held,
                    previous: p.previous,
                    current: p.current,
                    arrival,
                    age: arrival - p.captured,
                });
            }
        })?;
        Ok(Self {
            engine,
            audible,
            receiver,
            stats,
        })
    }
}

pub fn run(
    o: AudioOptions,
    mic: SharedMic,
    seconds: Option<u32>,
    loss_percent: u32,
) -> Result<(), Error> {
    let test = Loopback::start(&o, mic, loss_percent, true)?;
    if !o.silent {
        println!("Kopfhörer benutzen, über Lautsprecher pfeift es.");
    }
    let meter = Meter::new();
    while test.engine.is_running() && !meter.is_over(seconds) {
        thread::sleep(Duration::from_secs(1));
        println!("{} | {}", meter.elapsed(), test.engine.describe(&meter));
        let loss = test.receiver.lock().expect("Empfänger beschädigt").loss();
        println!("       {}", describe(&test.stats[0], loss));
    }
    test.engine.stop()
}
