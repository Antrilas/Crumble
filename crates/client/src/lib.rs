//! Alles außer der Oberfläche: Verbindung, Gespräch und Zustand des Chats.

pub mod call;
pub mod cookie;
pub mod engine;
pub mod keys;
pub mod link;
pub mod loopback;
pub mod session;
pub mod settings;
pub mod state;
pub mod stats;
pub mod update;

use std::path::PathBuf;

use audio::device::Error;

#[derive(Clone)]
pub struct AudioOptions {
    pub input: Option<String>,
    pub output: Option<String>,
    pub bitrate_kbps: u32,
    /// Alles berechnen, aber nur Stille ausgeben. Zum Testen.
    pub silent: bool,
}

impl Default for AudioOptions {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            bitrate_kbps: 64,
            silent: false,
        }
    }
}

/// Künstlich schlechtes Netz beim Empfang, zum Testen.
#[derive(Clone, Copy, Default)]
pub struct BadNetwork {
    pub loss_percent: u32,
    pub jitter_ms: u32,
}

/// Xorshift. Reicht, um ein schlechtes Netz nachzuahmen.
pub struct Random(u32);

impl Random {
    pub const SEEDED: Self = Self(0x9E37_79B9);

    /// Zahl von 0 bis unter `limit`.
    pub fn below(&mut self, limit: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % limit
    }
}

/// Ablage für Geräteschlüssel und Serveradresse, wenn nichts anderes angegeben ist.
pub fn default_data() -> Result<PathBuf, Error> {
    let base = std::env::var_os("APPDATA").ok_or("APPDATA is not set")?;
    Ok(PathBuf::from(base).join("claudecord"))
}
