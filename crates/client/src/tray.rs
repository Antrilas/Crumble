//! Das Symbol neben der Uhr. Es zeigt Ungelesenes und was in den Voice-Channels los ist.

use claudecord_client::state::State;
use slint::{ComponentHandle, Image};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, IsIconic, SM_CXSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow,
    ShowWindow,
};

use crate::{MainWindow, Tray, editor};

const ICON: &str = include_str!("../ui/icon.svg");
const BLUE: &str = "#2F6FE0";
const GREEN: &str = "#2ED573";
const RED: &str = "#FF4D4F";
/// Der Kurztext darf höchstens 127 Zeichen haben.
const MAX_TIP: usize = 120;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Voice {
    #[default]
    Empty,
    /// Andere sprechen, man selbst ist nicht dabei.
    Others,
    Inside,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub voice: Voice,
    pub unread: bool,
    pub tip: String,
}

pub fn look(state: &State) -> Look {
    let unread = state.channels.iter().any(|c| c.is_unread());
    let own = state.voice();
    let talking = |own: Option<_>| {
        let inside = state.peers.values().filter(|p| match own {
            Some(own) => p.voice == Some(own) && p.id != state.me,
            None => p.voice.is_some(),
        });
        inside.map(|p| p.name.as_str()).collect::<Vec<_>>()
    };
    let others = talking(own).join(", ");
    let voice = match own {
        Some(_) => Voice::Inside,
        None if others.is_empty() => Voice::Empty,
        None => Voice::Others,
    };
    let mut tip = String::from("Crumble");
    if unread {
        tip += "\nUnread messages";
    }
    tip += &match voice {
        Voice::Empty => String::new(),
        Voice::Others => format!("\nIn voice: {others}"),
        Voice::Inside if others.is_empty() => "\nYou are in voice".into(),
        Voice::Inside => format!("\nYou are in voice with {others}"),
    };
    if tip.chars().count() > MAX_TIP {
        tip = tip.chars().take(MAX_TIP).chain(['…']).collect();
    }
    Look { voice, unread, tip }
}

/// Grüne Kopfhörer: man ist selbst im Gespräch. Grüner Punkt: andere sind es. Roter Punkt:
/// Ungelesenes. Um die Punkte bleibt ein durchsichtiger Rand, damit sie sich abheben.
fn svg(look: &Look, size: i32) -> String {
    let start = ICON.find('>').map_or(0, |i| i + 1);
    let art = ICON[start..].trim_end().trim_end_matches("</svg>");
    // In 16 Pixeln wäre der Bügel sonst kaum zu sehen.
    let mut art = art.replace("stroke-width=\"17\"", "stroke-width=\"26\"");
    if look.voice == Voice::Inside {
        art = art.replace(BLUE, GREEN);
    }
    let (mut holes, mut dots) = (String::new(), String::new());
    let mut dot = |x: i32, y: i32, color: &str| {
        holes += &format!(r#"<circle cx="{x}" cy="{y}" r="74"/>"#);
        dots += &format!(r#"<circle cx="{x}" cy="{y}" r="56" fill="{color}"/>"#);
    };
    if look.unread {
        dot(198, 58, RED);
    }
    if look.voice == Voice::Others {
        dot(198, 198, GREEN);
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 256 256"><mask id="dots"><rect width="256" height="256" fill="#fff"/>{holes}</mask><g mask="url(#dots)">{art}</g>{dots}</svg>"##
    )
}

pub struct TrayIcon {
    tray: Tray,
    shown: Option<Look>,
}

impl TrayIcon {
    /// Ohne Symbol läuft die App genauso.
    pub fn new(ui: &MainWindow) -> Option<Self> {
        let tray = Tray::new().ok()?;
        tray.on_open(open);
        tray.on_quit(|| {
            let _ = slint::quit_event_loop();
        });
        let mut icon = Self { tray, shown: None };
        icon.show(Look {
            tip: "Crumble".into(),
            ..Look::default()
        });
        icon.tray.show().ok()?;
        // Schließen versteckt das Fenster nur. Das geschieht an Slint vorbei, damit Fenster und
        // Schreibfeld bestehen bleiben.
        ui.window().on_close_requested(|| match editor::window() {
            window if window.is_invalid() => {
                let _ = slint::quit_event_loop();
                slint::CloseRequestResponse::HideWindow
            }
            window => {
                let _ = unsafe { ShowWindow(window, SW_HIDE) };
                slint::CloseRequestResponse::KeepWindowShown
            }
        });
        Some(icon)
    }

    /// Zeichnet nur, wenn sich etwas geändert hat.
    pub fn show(&mut self, look: Look) {
        let old = self.shown.as_ref();
        if old == Some(&look) {
            return;
        }
        if old.is_none_or(|old| (old.voice, old.unread) != (look.voice, look.unread)) {
            let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
            let image = Image::load_from_svg_data(svg(&look, size).as_bytes());
            self.tray.set_picture(image.unwrap_or_default());
        }
        self.tray.set_tip(look.tip.as_str().into());
        self.shown = Some(look);
    }
}

/// Holt das Fenster nach vorn, auch wenn es versteckt ist.
pub fn open() {
    let window = editor::window();
    unsafe {
        let how = match IsIconic(window).as_bool() {
            true => SW_RESTORE,
            false => SW_SHOW,
        };
        let _ = ShowWindow(window, how);
        let _ = SetForegroundWindow(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{Channel, ChannelKind, Peer, ServerMessage, Status};

    #[test]
    fn icon_follows_voice_and_unread() {
        let peer = |id, name: &str, voice| Peer {
            id,
            name: name.into(),
            voice,
            status: Status::Online,
            silence: Default::default(),
        };
        let channel = |id, kind, latest| Channel {
            id,
            name: "x".into(),
            kind,
            latest,
            read: 0,
        };
        let mut state = State::default();
        let mut step = |latest, me, other| {
            state.apply(ServerMessage::Welcome {
                id: 1,
                name: "me".into(),
                channels: vec![
                    channel(1, ChannelKind::Text, latest),
                    channel(2, ChannelKind::Voice, 0),
                    channel(3, ChannelKind::Voice, 0),
                ],
                peers: vec![peer(1, "me", me), peer(2, "Ginger", other)],
                looks: Vec::new(),
                people: Vec::new(),
            });
            let look = look(&state);
            (look.voice, look.unread, look.tip)
        };
        let tip = |s: &str| s.to_owned();
        assert_eq!(step(0, None, None), (Voice::Empty, false, tip("Crumble")));
        assert_eq!(
            step(5, None, Some(2)),
            (
                Voice::Others,
                true,
                tip("Crumble\nUnread messages\nIn voice: Ginger")
            )
        );
        assert_eq!(
            step(0, Some(2), Some(2)),
            (
                Voice::Inside,
                false,
                tip("Crumble\nYou are in voice with Ginger")
            )
        );
        assert_eq!(
            step(0, Some(3), Some(2)),
            (Voice::Inside, false, tip("Crumble\nYou are in voice"))
        );
    }

    /// Alle Zustände sehen verschieden aus. Mit `CRUMBLE_TRAY=<Ordner>` landen sie dort als PNG.
    #[test]
    fn every_state_has_its_own_picture() {
        let mut seen = Vec::new();
        for voice in [Voice::Empty, Voice::Others, Voice::Inside] {
            for unread in [false, true] {
                let look = Look {
                    voice,
                    unread,
                    ..Look::default()
                };
                let svg = svg(&look, 16);
                let image = Image::load_from_svg_data(svg.as_bytes()).unwrap();
                let pixels = image.to_rgba8().unwrap();
                assert_eq!((pixels.width(), pixels.height()), (16, 16));
                if let Some(folder) = std::env::var_os("CRUMBLE_TRAY") {
                    let path = std::path::Path::new(&folder).join(format!("{}.png", seen.len()));
                    image::save_buffer(path, pixels.as_bytes(), 16, 16, image::ColorType::Rgba8)
                        .unwrap();
                }
                let bytes = pixels.as_bytes().to_vec();
                assert!(!seen.contains(&bytes));
                seen.push(bytes);
            }
        }
    }
}
