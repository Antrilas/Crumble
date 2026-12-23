//! Einstellungen dieses Geräts, gespeichert als JSON neben dem Geräteschlüssel.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use audio::device::Error;
use audio::mic::MicSettings;
use serde::{Deserialize, Serialize};

const FILE: &str = "einstellungen.json";

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Namen der Geräte, `None` ist das Standardgerät von Windows.
    pub input: Option<String>,
    pub output: Option<String>,
    #[serde(flatten)]
    pub mic: MicSettings,
    /// Lautstärke anderer Personen in Prozent, soweit nicht 100.
    pub volumes: BTreeMap<String, u16>,
}

impl Settings {
    /// Ist die Datei unlesbar, gelten die Standardwerte. Daran soll kein Start scheitern.
    pub fn load(data: &Path) -> Self {
        let text = fs::read(data.join(FILE)).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    pub fn save(&self, data: &Path) -> Result<(), Error> {
        fs::create_dir_all(data)?;
        // Erst daneben schreiben, damit bei einem Absturz keine halbe Datei bleibt.
        let new = data.join("einstellungen.neu");
        fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        Ok(fs::rename(new, data.join(FILE))?)
    }

    pub fn volume(&self, name: &str) -> u16 {
        self.volumes.get(name).copied().unwrap_or(100)
    }

    pub fn set_volume(&mut self, name: &str, percent: u16) {
        match percent {
            100 => self.volumes.remove(name),
            _ => self.volumes.insert(name.into(), percent),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio::mic::{Activation, Noise};

    #[test]
    fn roundtrip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("claudecord-test-{}", std::process::id()));
        assert_eq!(Settings::load(&dir), Settings::default());
        let mut settings = Settings {
            input: Some("Mikrofon (USB)".into()),
            mic: MicSettings {
                activation: Activation::Key,
                noise: Noise::Strong,
                ..Default::default()
            },
            ..Default::default()
        };
        settings.set_volume("Ben", 150);
        settings.set_volume("Anna", 100);
        settings.save(&dir).unwrap();
        settings.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), settings);
        assert_eq!(
            (settings.volume("Ben"), settings.volume("Anna")),
            (150, 100)
        );
        // Unbekanntes und Fehlendes aus anderen Versionen schadet nicht.
        fs::write(dir.join(FILE), r#"{"auto_gain":false,"neu":1}"#).unwrap();
        assert!(!Settings::load(&dir).mic.auto_gain);
        fs::write(dir.join(FILE), "kaputt").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        fs::remove_dir_all(dir).unwrap();
    }
}
