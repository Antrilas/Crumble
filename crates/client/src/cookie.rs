//! Zeichnet den Keks einer Person als SVG, 64 mal 64 groß.

use std::f32::consts::PI;
use std::fmt::Write;

use protocol::look::{COLORS, DOUGHS, Look, MASTERPIECE, SHAPES, TOPPINGS, Topping};

pub const DOUGH_COLORS: [u32; DOUGHS] = [
    0xdca45d, // Butter
    0xf0dcae, // Vanille
    0xc47a3c, // Ingwer
    0xf0964a, // Mandarine
    0xf2d35b, // Zitrone
    0x93ad5e, // Matcha
    0x8fd6b8, // Minze
    0x6f93e0, // Blaubeere
    0x2f6fdb, // Monsterblau
    0x9d7cc4, // Ube
    0xc3b4f0, // Lavendel
    0xe08d9b, // Erdbeere
    0xf279b8, // Kaugummi
    0xb8504a, // Red Velvet
    0x8f5a36, // Schokolade
    0x4a4f5c, // Anthrazit
    BLACK, WHITE,
];
pub const TOPPING_COLORS: [u32; COLORS] = [
    BLACK, WHITE, 0x4a2a17, // Zartbitter
    0x8a5230, // Vollmilch
    0xf5e3bd, // weiße Schokolade
    0xd98a2b, // Karamell
    0xffd23f, // Honig
    0xff8a3d, // Orange
    0xd6293f, // Kirsche
    0xff8fc0, // Rosa
    0x9a63e0, // Traube
    0x3f8cff, // Blau
    0x58d6a9, // Minze
    0x8fce3c, // Limette
];
const BLACK: u32 = 0x17181b;
const WHITE: u32 = 0xffffff;

struct Shape {
    name: &'static str,
    outline: &'static str,
    center: (f32, f32),
    /// Abstand der Sahnetupfer von der Mitte.
    cream: (f32, f32),
    /// Plätze für Stückchen. Jeder zweite oder dritte ergibt wieder eine gute Verteilung.
    slots: [(u8, u8); 12],
}

const BITTEN: usize = 0;
const SQUARE: usize = 4;
const BITES: &str = r#"<circle cx="44" cy="3" r="7.5"/><circle cx="54" cy="11" r="9"/><circle cx="62" cy="23" r="7.5"/>"#;

#[rustfmt::skip]
const SHAPE_LIST: [Shape; SHAPES] = [
    Shape {
        name: "Cookie",
        outline: r#"<circle cx="31" cy="33" r="29"/>"#,
        center: (31.0, 33.0),
        cream: (22.5, 22.5),
        slots: [(16, 36), (21, 19), (37, 26), (54, 33), (46, 40), (30, 42), (32, 13), (19, 50), (10, 27), (39, 54), (27, 30), (47, 51)],
    },
    Shape {
        name: "Round",
        outline: r#"<circle cx="32" cy="32" r="29"/>"#,
        center: (32.0, 32.0),
        cream: (22.5, 22.5),
        slots: [(17, 36), (21, 18), (38, 25), (54, 31), (46, 38), (31, 42), (33, 11), (19, 49), (10, 27), (39, 54), (27, 29), (49, 20)],
    },
    Shape {
        name: "Oval",
        outline: r#"<ellipse cx="32" cy="32" rx="30" ry="22"/>"#,
        center: (32.0, 32.0),
        cream: (22.5, 15.5),
        slots: [(14, 26), (24, 18), (36, 16), (48, 22), (54, 33), (44, 33), (33, 28), (22, 31), (12, 38), (24, 43), (36, 41), (46, 45)],
    },
    Shape {
        name: "Tall oval",
        outline: r#"<ellipse cx="32" cy="32" rx="22" ry="30"/>"#,
        center: (32.0, 32.0),
        cream: (15.5, 22.5),
        slots: [(26, 14), (18, 24), (16, 36), (22, 48), (33, 54), (33, 44), (28, 33), (31, 22), (38, 12), (43, 24), (41, 36), (45, 46)],
    },
    Shape {
        name: "Square",
        outline: r#"<rect x="4" y="4" width="56" height="56" rx="14"/>"#,
        center: (32.0, 32.0),
        cream: (22.5, 22.5),
        slots: [(15, 15), (31, 13), (48, 16), (53, 31), (23, 28), (39, 27), (31, 40), (46, 42), (13, 37), (20, 52), (51, 54), (36, 53)],
    },
];

/// Name und voreingestellte Farben. Die Reihenfolge ist auch die der Schichten.
const TOPPING_LIST: [(&str, [u8; 2]); TOPPINGS] = [
    ("Icing", [9, 0]),
    ("Half dip", [2, 0]),
    ("Waffle", [5, 0]),
    ("Swirl", [2, 0]),
    ("Drizzle", [1, 0]),
    ("Sprinkles", [9, 0]),
    ("Pearls", [1, 0]),
    ("Chips", [2, 0]),
    ("Chunks", [3, 0]),
    ("Nuts", [5, 0]),
    ("Stars", [6, 0]),
    ("Hearts", [8, 0]),
    ("Jam", [8, 5]),
    ("Cream", [1, 0]),
    ("Face", [0, 1]),
    ("Blob", [13, 0]),
    ("Angry eyes", [1, 0]),
    ("Shades", [0, 0]),
    ("Lips", [8, 0]),
    ("Moustache", [3, 0]),
    ("Bow tie", [11, 0]),
    ("Hat", [1, 0]),
    ("Crown", [6, 0]),
    ("Masterpiece", [12, 0]),
];
/// Diese liegen als einzelne Stückchen auf den Plätzen der Form.
const PIECES: std::ops::Range<u8> = 5..12;
const CHIPS: u8 = 7;
const JAM: u8 = 12;
const FACE: u8 = 14;
/// Liegt unter allen Gesichtern.
const BLOB: u8 = 15;

/// Wie mit der Maus in Paint gekritzelt: Fläche und Linien, von der Mitte des Kekses aus. Die
/// Fläche liegt absichtlich etwas daneben.
#[rustfmt::skip]
const DOODLES: [(&str, &str); TOPPINGS - BLOB as usize] = [
    ("M-15 -8L-11 -14L-4 -12L3 -15L11 -12L16 -5L13 2L17 9L11 16L5 14L3 20L-1 19L-4 13L-10 18L-15 13L-13 5L-18 -1ZM-12 -8L-9 -11L-7 -8L-10 -5ZM9 6L13 9L10 13L8 10ZM-12 9L-10 8L-9 13L-12 14Z",
     "M-16 -9L-12 -15.5L-8 -15L-4 -13L-1 -15L3 -16L8 -15.5L12 -13L15.5 -9L17 -5L14 -1L14.5 3L18 7L17.5 11L11 17L8 15.5L5 15.5L4.5 20L1 21.5L-2 20L-3 14L-7 15L-10 19.5L-14 17L-16.5 13L-14 9L-14.5 4L-19 0L-18.5 -5Z"),
    ("M-14 -7L-13.5 -1.5L-10 .5L-6.5 -.5L-4.5 -3.5ZM5 -3.5L7 0L10.5 1L14 -2L15 -7.5Z",
     "M-16.5 -9L-12 -7L-9 -6.2L-3.5 -3M-14.5 -8L-14 -1.5L-10.5 1L-6.5 0L-4.5 -3.5M4 -3L9 -6L12 -6.5L17 -9.5M5 -3.5L6.5 .5L10.5 1.5L14.5 -1.5L15.5 -8.5M-8.8 -4L-8 -1.8L-9.6 -2.2L-8.8 -4M9.6 -3.6L8.8 -1.4L10.4 -1.6L9.6 -3.6"),
    ("M-16 -8L-3 -7L-3 -1L-7 2.5L-12 2L-15.5 -2ZM3 -7L16 -8.5L15.5 -1L12 2.5L6.5 2L3.5 -2Z",
     "M-24 -9L-17 -8.5L-10 -8L-2.5 -8L-2.5 -1.5L-6 2.5L-12 3L-16 -1L-17 -8.5M-2.5 -5.5L0 -6.5L2.5 -5.5M2.5 -8L10 -8L17 -9L16 -1L12 3L6 2L2.5 -2L2.5 -8M17 -9L24 -10"),
    ("M-13 8L-8 6.5L-2 8L3 6L9 7.5L14 10L9 14L1 16L-7 14.5Z",
     "M-15 8L-10 5L-6 5.5L-2 7L1 5.5L5 4.5L10 6L16 9.5L12 13L7 15.5L1 17L-5 16L-10 13L-15 8L-9 9.5L-4 9L1 10.5L7 9L16 9.5M-3 13.5L1 14L4 13"),
    ("M0 5L-5 3.5L-10 5L-15 2L-13 8L-7 9.5L0 7L7 9L13 7.5L15 2L10 5L5 3.5Z",
     "M0 5L-3 2.5L-7 3L-11 5L-15 4L-17.5 0L-17 5L-13 9L-8 10.5L-3 9.5L0 7L4 10L9 10L14 8L17.5 4L17 -.5L14.5 4L10 5L6 2.5L3 3L0 5L0 7M-9 6L-6 8M9 5.5L6 8"),
    ("M-11 18L-2 20L-2 23L-10 25.5ZM3 20L11 17.5L11 25L3 23Z",
     "M-12 16.5L-7 18L-2.5 20L-2 23.5L-7 24.5L-11 27L-12.5 22L-12 16.5M3 19.5L8 17.5L12.5 16L12 21L12.5 26L7 24.5L3 23.5M-2.5 19L3 18.5L3.5 24L-2 24.5L-2.5 19M-9 20.5L-5 21.5M9 20L6 21.5"),
    ("M-10 -14L-10 -19L-8 -23.5L-3 -25L0 -23.5L4 -25.5L8 -23L9.5 -18L9 -13L16 -15L18 -13L13 -10L2 -9L-9 -9.5L-18 -12L-16 -15Z",
     "M-11 -14L-11.5 -19L-9 -24.5L-6 -25L-3 -26.5L0 -24.5L4 -27L9 -24L10.5 -18L10 -13.5M-11 -14L-17 -17L-21.5 -15L-18 -11L-9 -8.5L3 -8L14 -9.5L20.5 -13.5L17 -16.5L10 -13.5L-1 -12.5L-11 -14M-11.5 -17.5L-4 -16L4 -16.5L10.5 -17.5"),
    ("M-13 -11L-14 -20L-8 -15L-4 -23L1 -16L6 -22L9 -15L14 -18L12 -10L0 -9Z",
     "M-14 -10L-14.5 -16L-16 -22L-12 -19.5L-8 -16L-6 -21L-4 -25.5L-1 -21L1 -17L4 -21L7 -24.5L8 -20L9 -16L15 -20L14 -14L13 -9L6 -8.5L0 -8L-8 -8.5L-14 -10M-9 -12L-7 -12.5M-1 -12L1.5 -11.5M7 -12.5L9 -12"),
    ("M-21.5 -11.8L-19 -14L-8.8 -14.7L-6.2 -14L-5.5 -8.2L-1.5 -7.8L-0.4 -5.3L1.5 -3.8L2.9 -6.4L5.8 -7.4L6.2 -12.2L9.5 -12.7L13.9 -11.8L15.7 -14L19.3 -13.3L19.1 -8.2L15.7 -7.1L15.2 -0.9L12.4 3.5L11.3 9.2L2.6 9.2L2 6.4L0.7 6.4L0.4 9.7L-1.5 12.6L-6.2 12.8L-3.6 15.5L1.5 17L8 19.2L16.1 20.1L14.6 22.8L11.3 24.1L4.4 23.6L-4.4 21.4L-9.5 18.5L-14.2 16.6L-16.4 11.5L-16.1 0.6L-15.7 -2L-21.5 -4.5ZM-4.4 -12.9L1.5 -13.3L1.8 -9.3L-3.6 -8.8ZM5.5 -2.2L9.9 -2.7L8.4 1.7L7.3 1.3ZM10.2 -6.4L11.1 -6.7L10.8 -3.4L9.5 -3.1ZM-2.9 0.2L-1.1 1.9L-3.6 2ZM-15.7 -8L-12.8 -9.9L-9.5 -9.5L-10.1 -6.6L-13.1 -6.1Z",
     "M-7.3 -15.8L-6.7 -18.8L-6 -22L-4.2 -24.6L-2.2 -25L4.4 -25L5.1 -21.3L5.5 -15.5M5.5 -16.1L14.6 -16.2L18.6 -14.7L21.2 -12.9L22.5 -10.7L21.5 -7.1L19.3 -4.2L15.3 -2.5M5.5 -15.6L1.5 -15.1L-5.8 -15.6L-15 -15.8L-18.6 -14.4L-20.4 -11.8L-22.6 -7.8L-23.9 -4.5L-23.9 -1.4L-20.1 -0.5L-16.6 0.6L-16.6 5L-18.1 7.9L-17.9 10.8L-15.7 14.5L-14.6 17.4L-13.9 22.1L-9.5 22.5L-4.4 24.3L4.4 25.3L11.3 24.5L16.4 21.4L16.8 18.1L13.1 17M-6.6 -14.2L-3.6 -15.2L-3.6 -14.3L1.5 -14.7M-4.4 24.3L-4.5 26.7M2.2 25.3L2.3 26.9M-15.3 -8.2L-12.8 -9.6L-10.1 -9.2L-11.7 -8L-10.4 -6.9L-12.8 -6.6L-15.3 -8.2M-12.6 -9.2L-12.4 -7M1.8 -8L3.6 -9.3L6 -10.1L5.5 -7.4L3.6 -6.9L1.8 -8M3.9 -8.9L4.4 -7.3M14.2 1.9L20.4 1.9L23.7 3.5L23.7 5.3L19 6.1L12.8 7.9L12.8 10.8L14.2 14.5M0 10.2L5.1 11.9L10.2 13.4L14.2 14.5L13.1 17L8.8 16.8L4.4 14.8L-0.7 12.3L0 10.2M5.1 15L6.2 13.9L7.4 16.2"),
];

pub fn shape_name(shape: usize) -> &'static str {
    SHAPE_LIST[shape].name
}

pub fn topping_name(kind: u8) -> &'static str {
    TOPPING_LIST[kind as usize].0
}

/// Beschriftung der Farben eines Toppings, die zweite ist leer, wenn es nur eine hat.
pub fn color_labels(kind: u8) -> [&'static str; 2] {
    match kind {
        JAM => ["Filling", "Ring"],
        FACE => ["Pupils, mouth", "Eyes"],
        BLOB.. => ["Fill", "Lines"],
        _ => ["Color", ""],
    }
}

pub fn topping(kind: u8) -> Topping {
    let colors = TOPPING_LIST[kind as usize].1;
    Topping { kind, colors }
}

/// Der Keks von jemandem, der sich keinen ausgesucht hat. Die Teigsorte hängt am Namen.
pub fn default_look(name: &str) -> Look {
    const USUAL: [u8; 8] = [0, 14, 13, 1, 5, 7, 11, 9];
    let sum = name
        .bytes()
        .fold(7u32, |n, b| n.wrapping_mul(31) ^ b as u32);
    Look {
        shape: BITTEN as u8,
        dough: USUAL[(sum % 8) as usize],
        toppings: vec![topping(CHIPS)],
    }
}

/// `look` muss gültig sein.
pub fn svg(look: &Look) -> String {
    let index = look.shape as usize;
    let shape = &SHAPE_LIST[index];
    let bitten = index == BITTEN;
    let mut toppings = look.toppings.clone();
    toppings.sort_unstable_by_key(|t| (![BLOB, MASTERPIECE].contains(&t.kind), t.kind));
    let pieces: Vec<_> = toppings
        .iter()
        .filter(|t| PIECES.contains(&t.kind))
        .collect();

    let mut art = String::new();
    for t in toppings.iter().filter(|t| t.kind < PIECES.start) {
        draw(&mut art, t, index);
    }
    if !pieces.is_empty() {
        const TURNS: [i32; 12] = [0, 24, -18, 40, -32, 12, -8, 30, -26, 16, -38, 6];
        for (i, ((x, y), turn)) in shape.slots.iter().zip(TURNS).enumerate() {
            let _ = write!(art, r#"<g transform="translate({x} {y}) rotate({turn})">"#);
            draw(&mut art, pieces[i % pieces.len()], index);
            art += "</g>";
        }
    }
    for t in toppings.iter().filter(|t| t.kind >= PIECES.end) {
        draw(&mut art, t, index);
    }

    let outline = shape.outline;
    let dough = DOUGH_COLORS[look.dough as usize];
    // Ein schwarzer Keks wäre im dunklen Chat sonst nicht zu erkennen.
    let (rim, strength) = match dough {
        BLACK => ("#fff", 0.32),
        _ => ("#000", 0.17),
    };
    let (mask, masked, bites) = match bitten {
        true => (
            format!(
                r##"<mask id="m"><rect width="64" height="64" fill="#fff"/><g fill="#000">{BITES}</g></mask>"##
            ),
            r#" mask="url(#m)""#,
            BITES,
        ),
        false => (String::new(), "", ""),
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">{mask}<clipPath id="c">{outline}</clipPath><g{masked}><g fill="#{dough:06x}">{outline}</g><g clip-path="url(#c)"><g fill="none" stroke="{rim}" stroke-width="5" opacity="{strength}">{outline}{bites}</g>{art}</g></g></svg>"##
    )
}

fn line(art: &mut String, path: &str, color: &str, width: f32) {
    let _ = write!(
        art,
        r#"<path d="{path}" fill="none" stroke="{color}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"/>"#
    );
}

fn draw(art: &mut String, topping: &Topping, shape: usize) {
    let hex = |i: usize| format!("#{:06x}", TOPPING_COLORS[topping.colors[i] as usize]);
    let (c, d) = (&*hex(0), &*hex(1));
    let Shape {
        outline,
        center: (x, y),
        cream,
        ..
    } = &SHAPE_LIST[shape];
    let shine = |art: &mut String, path: &str| {
        *art += r#"<g opacity=".6">"#;
        line(art, path, "#fff", 2.4);
        *art += "</g>";
    };
    // In einen String zu schreiben gelingt immer.
    let _ = match topping.kind {
        0 => {
            let _ = write!(
                art,
                r##"<g transform="translate({x} {y}) scale(.76) translate(-{x} -{y})" fill="{c}" stroke="#000" stroke-opacity=".12" stroke-width="2">{outline}</g><g transform="translate({x} {y})">"##
            );
            shine(art, "M-14 -7Q-11 -13 -5 -15");
            write!(art, "</g>")
        }
        1 => {
            let _ = write!(
                art,
                r#"<path d="M-2 34Q8 27 17 33T34 33T50 33T68 31V68H-2Z" fill="{c}"/>"#
            );
            shine(art, "M13 45Q17 52 25 55");
            Ok(())
        }
        2 => {
            line(
                art,
                "M17 0V64M32 0V64M47 0V64M0 17H64M0 32H64M0 47H64",
                c,
                2.6,
            );
            Ok(())
        }
        3 => {
            let mut path = String::new();
            for i in 0..66 {
                let (r, a) = (1.5 + i as f32 * 0.37, i as f32 * 0.3);
                let step = if i == 0 { 'M' } else { 'L' };
                let _ = write!(path, "{step}{:.1} {:.1}", x + r * a.cos(), y + r * a.sin());
            }
            line(art, &path, c, 4.2);
            Ok(())
        }
        4 => {
            let stripes = "M4 22Q16 18 24 3M3 40Q28 32 40 2M10 54Q38 42 54 8M24 62Q48 50 62 24M42 62Q54 54 62 42";
            line(art, stripes, c, 3.0);
            Ok(())
        }
        5 => {
            let crumbs = "M-4.5 -2L-1.5 -4M1.5 -.5L4.5 1.5M-3.5 4L-.5 3.5";
            line(art, crumbs, c, 2.1);
            Ok(())
        }
        6 => write!(
            art,
            r#"<g fill="{c}"><circle cx="-2.8" cy="-1.8" r="1.7"/><circle cx="2.6" cy="-2.4" r="1.7"/><circle cx=".4" cy="2.9" r="1.7"/></g>"#
        ),
        7 => write!(art, r#"<circle r="3.9" fill="{c}"/>"#),
        8 => write!(
            art,
            r#"<rect x="-4" y="-4" width="8" height="8" rx="1.6" fill="{c}"/>"#
        ),
        9 => write!(
            art,
            r##"<ellipse rx="2.9" ry="5.3" fill="{c}"/><path d="M0 -3V3" stroke="#000" stroke-opacity=".22"/>"##
        ),
        10 => {
            let mut path = String::new();
            for i in 0..10 {
                let (r, a) = ([5.0, 2.3][i % 2], i as f32 * PI / 5.0);
                let step = if i == 0 { 'M' } else { 'L' };
                let _ = write!(path, "{step}{:.1} {:.1}", r * a.sin(), -r * a.cos());
            }
            write!(
                art,
                r#"<path d="{path}Z" fill="{c}" stroke="{c}" stroke-width="1.2" stroke-linejoin="round"/>"#
            )
        }
        11 => write!(
            art,
            r#"<path d="M0 4.8C-3.8 1.8 -5 0 -5 -1.9C-5 -5 -1 -5.2 0 -2.3C1 -5.2 5 -5 5 -1.9C5 0 3.8 1.8 0 4.8Z" fill="{c}"/>"#
        ),
        12 => {
            let _ = write!(
                art,
                r#"<g transform="translate({x} {y})"><circle r="14.5" fill="{d}"/><circle r="11.5" fill="{c}"/>"#
            );
            shine(art, "M-7 -3.5Q-5 -7.5 0 -8");
            write!(art, "</g>")
        }
        13 => {
            for i in 0..12 {
                let (sin, cos) = (i as f32 * PI / 6.0).sin_cos();
                // Bei der eckigen Form folgen die Tupfer den Kanten.
                let out = match shape {
                    SQUARE => sin.abs().max(cos.abs()).powf(-0.8),
                    _ => 1.0,
                };
                let _ = write!(
                    art,
                    r##"<circle cx="{:.1}" cy="{:.1}" r="4.2" fill="{c}" stroke="#000" stroke-opacity=".16"/>"##,
                    x + cream.0 * out * sin,
                    y - cream.1 * out * cos,
                );
            }
            Ok(())
        }
        FACE => {
            let _ = write!(
                art,
                r#"<g transform="translate({x} {y})"><g fill="{d}"><circle cx="-8.5" cy="-6" r="7"/><circle cx="8.5" cy="-6" r="7"/></g><g fill="{c}"><circle cx="-7" cy="-4.8" r="3.5"/><circle cx="7" cy="-4.8" r="3.5"/></g>"#
            );
            line(art, "M-11 8Q0 19 11 8", c, 3.6);
            write!(art, "</g>")
        }
        _ => {
            let (fill, lines) = DOODLES[(topping.kind - BLOB) as usize];
            // Auf den schmalen Formen kleiner, sonst fehlten Hut und Fliege.
            let scale = cream.0.min(cream.1) / 22.5;
            let mut width = 1.5;
            // Eine ganze Figur auf weißem Papier, der Vorlage des Nutzers nachgezeichnet.
            if topping.kind == MASTERPIECE {
                width = 1.1;
                let _ = write!(
                    art,
                    r##"<g transform="translate({x} {y}) scale(.92) translate(-{x} -{y})" fill="#fff">{outline}</g>"##
                );
            }
            let _ = write!(
                art,
                r#"<g transform="translate({x} {y}) scale({scale:.2})"><path transform="translate(.9 .7)" d="{fill}" fill="{c}" fill-rule="evenodd"/>"#
            );
            line(art, lines, d, width);
            write!(art, "</g>")
        }
    };
}
