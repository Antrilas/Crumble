//! Der Keks einer Person. Übertragen werden nur Nummern, gezeichnet wird er im Client.
//!
//! Neue Formen, Toppings und Farben nur hinten anfügen, sonst ändern sich gespeicherte Kekse.

use serde::{Deserialize, Serialize};

pub const SHAPES: usize = 5;
pub const DOUGHS: usize = 18;
pub const TOPPINGS: usize = 24;
/// Farben der Toppings.
pub const COLORS: usize = 14;
/// So viele Toppings passen zugleich auf einen Keks.
pub const MAX_TOPPINGS: usize = 3;
/// Eine Figur für eine bestimmte Person. Sehen können sie alle, aussuchen nur sie.
pub const MASTERPIECE: u8 = 23;

/// Ob sich jemand mit diesem Namen das Topping aussuchen darf.
pub fn may_pick(kind: u8, name: &str) -> bool {
    kind != MASTERPIECE || name.to_lowercase().contains("zarg")
}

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
    pub fn may_belong_to(&self, name: &str) -> bool {
        self.toppings.iter().all(|t| may_pick(t.kind, name))
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masterpiece_is_for_one_person() {
        for name in ["zarg", "ZARG", "xXZargXx"] {
            assert!(may_pick(MASTERPIECE, name), "{name}");
        }
        assert!(!may_pick(MASTERPIECE, "Anna") && may_pick(0, "Anna"));
    }
}
