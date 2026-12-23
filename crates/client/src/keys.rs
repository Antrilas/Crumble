//! Sprechtaste. Der Zustand wird abgefragt statt über einen Hook mitgelesen: Das funktioniert
//! auch, wenn ein Spiel im Vordergrund ist, und sieht nie, was sonst getippt wird.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW,
};

const ESCAPE: u16 = 0x1B;

pub fn is_down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}

/// Wartet auf eine neue Taste. Beim Start schon gedrückte zählen erst nach dem Loslassen.
pub struct Picker {
    before: [bool; 256],
}

pub enum Picked {
    Key(u16),
    Cancelled,
}

impl Default for Picker {
    fn default() -> Self {
        Self {
            before: std::array::from_fn(|key| is_down(key as u16)),
        }
    }
}

impl Picker {
    /// Regelmäßig aufrufen, bis etwas zurückkommt.
    pub fn poll(&mut self) -> Option<Picked> {
        for key in 1..255u16 {
            let down = is_down(key);
            let before = std::mem::replace(&mut self.before[key as usize], down);
            // Linke und rechte Maustaste bedienen die App. Umschalt, Strg und Alt gibt es
            // auch getrennt nach links und rechts.
            if !down || before || matches!(key, 1 | 2 | 0x10..=0x12) {
                continue;
            }
            return Some(match key {
                ESCAPE => Picked::Cancelled,
                _ => Picked::Key(key),
            });
        }
        None
    }
}

/// Beschriftung der Taste in der Sprache der Tastatur.
pub fn name(key: u16) -> String {
    match key {
        0x04 => return "Middle mouse button".into(),
        0x05 => return "Mouse button 4".into(),
        0x06 => return "Mouse button 5".into(),
        // Windows kennt für F13 bis F24 keine Beschriftung.
        0x7C..=0x87 => return format!("F{}", key - 0x6F),
        _ => {}
    }
    let mut text = [0; 64];
    let len = unsafe {
        let scan = MapVirtualKeyW(key as u32, MAPVK_VK_TO_VSC_EX);
        let extended = (scan & 0xFF00 != 0) as u32;
        GetKeyNameTextW(((scan & 0xFF) << 16 | extended << 24) as i32, &mut text)
    };
    match len {
        1.. => String::from_utf16_lossy(&text[..len as usize]),
        _ => format!("Key {key}"),
    }
}
