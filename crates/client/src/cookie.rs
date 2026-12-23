//! Zeichnet den Keks einer Person als SVG, 64 mal 64 groß.

use std::f32::consts::PI;
use std::fmt::Write;

use protocol::look::{COLORS, DOUGHS, Look, SHAPES, TOPPINGS, Topping};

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
];
/// Diese liegen als einzelne Stückchen auf den Plätzen der Form.
const PIECES: std::ops::Range<u8> = 5..12;
const CHIPS: u8 = 7;
const JAM: u8 = 12;
const FACE: u8 = 14;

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
    toppings.sort_unstable_by_key(|t| t.kind);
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
        _ => {
            let _ = write!(
                art,
                r#"<g transform="translate({x} {y})"><g fill="{d}"><circle cx="-8.5" cy="-6" r="7"/><circle cx="8.5" cy="-6" r="7"/></g><g fill="{c}"><circle cx="-7" cy="-4.8" r="3.5"/><circle cx="7" cy="-4.8" r="3.5"/></g>"#
            );
            line(art, "M-11 8Q0 19 11 8", c, 3.6);
            write!(art, "</g>")
        }
    };
}
