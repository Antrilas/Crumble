//! Der Keks einer Person. Übertragen werden nur Nummern, gezeichnet wird er im Client.
//!
//! Neue Formen, Toppings und Farben nur hinten anfügen, sonst ändern sich gespeicherte Kekse.

use serde::{Deserialize, Serialize};

pub const SHAPES: usize = 5;
pub const DOUGHS: usize = 18;
pub const TOPPINGS: usize = 15;
/// Farben der Toppings.
pub const COLORS: usize = 14;
/// So viele Toppings passen zugleich auf einen Keks.
pub const MAX_TOPPINGS: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Look {
    pub shape: u8,
    pub dough: u8,
    pub toppings: Vec<Topping>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Topping {
    pub kind: u8,
    /// Die zweite Farbe nutzen nur manche.
    pub colors: [u8; 2],
}

impl Look {
    pub fn is_valid(&self) -> bool {
        let below = |n: u8, limit| (n as usize) < limit;
        let known = |t: &Topping| {
            below(t.kind, TOPPINGS) && t.colors.iter().all(|color| below(*color, COLORS))
        };
        let twice = |i: usize| {
            let (before, rest) = self.toppings.split_at(i);
            before.iter().any(|t| t.kind == rest[0].kind)
        };
        below(self.shape, SHAPES)
            && below(self.dough, DOUGHS)
            && self.toppings.len() <= MAX_TOPPINGS
            && self.toppings.iter().all(known)
            && !(0..self.toppings.len()).any(twice)
    }
}
