//! Profilseite: der eigene Keks und das Passwort.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::rc::Rc;

use claudecord_client::cookie::{self, DOUGH_COLORS, TOPPING_COLORS};
use protocol::look::{COLORS, DOUGHS, Look, MAX_TOPPINGS, SHAPES, TOPPINGS, Topping, may_pick};
use protocol::{ClientMessage, MIN_PASSWORD, PasswordChange};
use slint::{Color, Image, ModelRc, VecModel};

use crate::app::{App, sync, with_app};
use crate::{CookieTile, MainWindow, ToppingRow};

#[derive(Default)]
pub struct Profile {
    shapes: Rc<VecModel<CookieTile>>,
    toppings: Rc<VecModel<CookieTile>>,
    chosen: Rc<VecModel<ToppingRow>>,
}

pub fn connect(ui: &MainWindow) -> Profile {
    let profile = Profile::default();
    ui.set_cookie_shapes(ModelRc::from(profile.shapes.clone()));
    ui.set_cookie_toppings(ModelRc::from(profile.toppings.clone()));
    ui.set_cookie_chosen(ModelRc::from(profile.chosen.clone()));
    ui.set_dough_colors(palette(&DOUGH_COLORS));
    ui.set_topping_colors(palette(&TOPPING_COLORS));

    ui.on_open_profile(|| {
        with_app(|app| {
            app.show_password_result("", "");
            app.show_profile();
            app.ui.set_profile_open(true);
        })
    });
    ui.on_pick_dough(|i| change(move |look, _| look.dough = i as u8));
    ui.on_pick_shape(|i| change(move |look, _| look.shape = i as u8));
    ui.on_toggle_topping(|i| {
        change(move |look, name| {
            let Some(kind) = toppings_for(name).nth(i as usize) else {
                return;
            };
            let before = look.toppings.len();
            look.toppings.retain(|t| t.kind != kind);
            if look.toppings.len() == before && before < MAX_TOPPINGS {
                look.toppings.push(cookie::topping(kind));
            }
        })
    });
    ui.on_pick_topping_color(|kind, slot, color| {
        change(move |look, _| {
            if let Some(t) = look.toppings.iter_mut().find(|t| t.kind == kind as u8) {
                t.colors[slot as usize] = color as u8;
            }
        })
    });
    ui.on_surprise(|| change(|look, name| *look = random_look(name)));
    ui.on_change_password(|old, new, repeated| {
        with_app(move |app| {
            let problem = if old.is_empty() || new.is_empty() {
                "Please enter your current and a new password".into()
            } else if new.len() < MIN_PASSWORD {
                format!("The password needs at least {MIN_PASSWORD} characters")
            } else if new != repeated {
                "The two passwords do not match".into()
            } else if !app.state.online {
                "Not connected".into()
            } else {
                String::new()
            };
            app.show_password_result(&problem, "");
            if problem.is_empty() {
                app.ui.set_password_busy(true);
                let (old, new) = (old.into(), new.into());
                let change = PasswordChange { old, new };
                app.send([ClientMessage::ChangePassword(change)]);
            }
        })
    });
    profile
}

/// Ändert den eigenen Keks und zeigt ihn sofort. Die anderen sehen ihn über den Server.
fn change(work: impl FnOnce(&mut Look, &str) + 'static) {
    with_app(|app| {
        if !app.state.online {
            return;
        }
        let name = app.state.name.clone();
        let mut look = app.look_of(&name);
        work(&mut look, &name);
        app.state.looks.insert(name, look.clone());
        app.send([ClientMessage::Look(look)]);
        app.show_follow();
        app.show_profile();
    });
}

impl App {
    pub fn look_of(&self, name: &str) -> Look {
        match self.state.looks.get(name) {
            Some(look) if look.is_valid() => look.clone(),
            _ => cookie::default_look(name),
        }
    }

    /// Dieselbe Person bekommt immer dasselbe Bild, sonst gälten alle Zeilen als geändert.
    pub fn cookie_of(&self, name: &str) -> Image {
        let look = self.look_of(name);
        let mut cookies = self.cookies.borrow_mut();
        cookies.entry(look).or_insert_with_key(image).clone()
    }

    pub fn show_profile(&self) {
        let look = self.look_of(&self.state.name);
        let with = |toppings: Vec<Topping>| {
            image(&Look {
                toppings,
                ..look.clone()
            })
        };
        self.ui.set_dough(look.dough as i32);
        self.ui.set_plain_cookie(with(Vec::new()));
        let shapes = (0..SHAPES).map(|i| CookieTile {
            name: cookie::shape_name(i).into(),
            image: image(&Look {
                shape: i as u8,
                ..look.clone()
            }),
            selected: i == look.shape as usize,
            enabled: true,
        });
        sync(&self.profile.shapes, shapes.collect());
        let full = look.toppings.len() == MAX_TOPPINGS;
        let toppings = toppings_for(&self.state.name).map(|kind| {
            let chosen = look.toppings.iter().find(|t| t.kind == kind);
            CookieTile {
                name: cookie::topping_name(kind).into(),
                image: with(vec![*chosen.unwrap_or(&cookie::topping(kind))]),
                selected: chosen.is_some(),
                enabled: chosen.is_some() || !full,
            }
        });
        sync(&self.profile.toppings, toppings.collect());
        let chosen = look.toppings.iter().map(|t| {
            let labels = cookie::color_labels(t.kind);
            ToppingRow {
                kind: t.kind as i32,
                name: cookie::topping_name(t.kind).into(),
                image: with(vec![*t]),
                first_label: labels[0].into(),
                second_label: labels[1].into(),
                first: t.colors[0] as i32,
                second: t.colors[1] as i32,
            }
        });
        sync(&self.profile.chosen, chosen.collect());
    }

    pub fn show_password_result(&self, error: &str, note: &str) {
        self.ui.set_password_busy(false);
        self.ui.set_password_error(error.into());
        self.ui.set_password_note(note.into());
    }
}

fn image(look: &Look) -> Image {
    Image::load_from_svg_data(cookie::svg(look).as_bytes()).unwrap_or_default()
}

fn palette(colors: &[u32]) -> ModelRc<Color> {
    let colors = colors
        .iter()
        .map(|c| Color::from_argb_encoded(0xff00_0000 | c));
    ModelRc::new(VecModel::from_iter(colors))
}

/// In der Reihenfolge der Kacheln.
fn toppings_for(name: &str) -> impl Iterator<Item = u8> {
    (0..TOPPINGS as u8).filter(move |kind| may_pick(*kind, name))
}

fn random_look(name: &str) -> Look {
    let below = |n: usize| (RandomState::new().build_hasher().finish() % n as u64) as u8;
    let mut toppings: Vec<Topping> = Vec::new();
    for _ in 0..=below(MAX_TOPPINGS) {
        let kind = below(TOPPINGS);
        if may_pick(kind, name) && toppings.iter().all(|t| t.kind != kind) {
            let first = below(COLORS);
            // Nie zweimal dieselbe Farbe.
            let second = (first + 1 + below(COLORS - 1)) % COLORS as u8;
            let colors = [first, second];
            toppings.push(Topping { kind, colors });
        }
    }
    Look {
        shape: below(SHAPES),
        dough: below(DOUGHS),
        toppings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cookie_can_be_drawn() {
        for shape in 0..SHAPES as u8 {
            for kind in 0..TOPPINGS as u8 {
                let toppings = vec![cookie::topping(kind)];
                let dough = 0;
                let look = Look {
                    shape,
                    dough,
                    toppings,
                };
                assert!(look.is_valid());
                assert_eq!(image(&look).size().width, 64, "{look:?}");
            }
        }
        let looks: Vec<_> = (0..200).map(|_| random_look("Anna")).collect();
        assert!(
            looks
                .iter()
                .all(|l| l.is_valid() && l.may_belong_to("Anna"))
        );
    }
}
