//! Das Suchfenster für GIFs, Sticker und Memes.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use claudecord_client::klipy::{self, Hit};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::app::{App, is_in_foreground, with_app};
use crate::media::in_app;
use crate::pictures::{self, Life, Pixels, Room};
use crate::{GifTile, MainWindow};

/// Platz für die Kacheln und ihr Abstand, in logischen Pixeln.
const WIDTH: f32 = 400.0;
const GAP: f32 = 8.0;
/// Spalten je Reiter.
const COLUMNS: [usize; 3] = [2, 3, 2];
/// So lange nach dem letzten Buchstaben beginnt die Suche.
const PAUSE: Duration = Duration::from_millis(400);
const MAX_PAGES: u32 = 10;

struct Tile {
    hit: Hit,
    loading: bool,
    /// Inhalt, wenn es sich bewegt.
    animation: Option<Arc<[u8]>>,
    life: Life,
}

#[derive(Default)]
pub struct Gifs {
    kind: usize,
    query: String,
    page: u32,
    has_more: bool,
    loading: bool,
    /// Zählt mit jeder Suche weiter. Antworten auf frühere gelten nicht mehr.
    search: u64,
    tiles: Vec<Tile>,
    shown: Rc<VecModel<GifTile>>,
    /// Untere Kante jeder Spalte.
    columns: Vec<f32>,
    /// Name und Suchwort der Vorschläge je Reiter.
    categories: HashMap<usize, Vec<(String, String)>>,
    pause: Timer,
}

pub fn connect(ui: &MainWindow) -> Gifs {
    let gifs = Gifs::default();
    ui.set_gifs(ModelRc::from(gifs.shown.clone()));
    ui.set_gifs_available(klipy::is_available());
    ui.on_search_gifs(|kind, text, now| {
        with_app(move |app| app.search_gifs(kind as usize, &text, now))
    });
    ui.on_more_gifs(|| with_app(App::more_gifs));
    ui.on_want_gif(|i| with_app(move |app| app.want_gif(i as usize)));
    ui.on_send_gif(|i| {
        with_app(move |app| {
            if let Some(tile) = app.gifs.tiles.get(i as usize) {
                let message = tile.hit.large.message();
                app.post_now(&message);
            }
        })
    });
    ui.on_close_gifs(|| {
        with_app(|app| {
            app.gifs.pause.stop();
            app.gifs.clear();
        })
    });
    gifs
}

impl Gifs {
    fn clear(&mut self) {
        self.search += 1;
        self.tiles.iter().for_each(|t| t.life.stop());
        self.tiles.clear();
        self.shown.clear();
        self.columns = vec![0.0; COLUMNS[self.kind]];
        (self.page, self.has_more, self.loading) = (0, false, false);
    }

    /// Setzt eine Kachel unter die kürzeste Spalte. So bleibt die Reihenfolge erhalten.
    fn add(&mut self, hit: Hit) {
        let count = self.columns.len();
        let width = (WIDTH - GAP * (count - 1) as f32) / count as f32;
        let height = width * hit.small.height as f32 / hit.small.width as f32;
        let mut column = 0;
        for i in 1..count {
            if self.columns[i] < self.columns[column] {
                column = i;
            }
        }
        self.shown.push(GifTile {
            x: column as f32 * (width + GAP),
            y: self.columns[column],
            width,
            height,
            title: hit.small.title.as_str().into(),
            ..Default::default()
        });
        self.columns[column] += height + GAP;
        self.tiles.push(Tile {
            hit,
            loading: false,
            animation: None,
            life: Life::default(),
        });
    }
}

impl App {
    fn search_gifs(&mut self, kind: usize, text: &str, now: bool) {
        self.gifs.pause.stop();
        let kind = kind.min(COLUMNS.len() - 1);
        self.show_gif_categories(kind);
        // Ein Vorschlag zeigt seinen Namen, gesucht wird sein Suchwort.
        let categories = self.gifs.categories.get(&kind).into_iter().flatten();
        let mut known = categories.filter(|(name, _)| name == text);
        let query = known.next().map_or(text, |(_, query)| query).trim();
        let is_same = kind == self.gifs.kind && query == self.gifs.query && self.gifs.page > 0;
        if is_same {
            return;
        }
        (self.gifs.kind, self.gifs.query) = (kind, query.to_owned());
        if now || query.is_empty() {
            return self.start_gifs();
        }
        let start = || with_app(App::start_gifs);
        self.gifs.pause.start(TimerMode::SingleShot, PAUSE, start);
    }

    fn start_gifs(&mut self) {
        self.gifs.clear();
        self.ui.set_gifs_height(0.0);
        self.ui.set_gifs_note("Loading …".into());
        self.gifs.has_more = true;
        self.more_gifs();
    }

    fn more_gifs(&mut self) {
        let gifs = &mut self.gifs;
        if gifs.loading || !gifs.has_more || gifs.page >= MAX_PAGES {
            return;
        }
        gifs.loading = true;
        let (kind, query) = (gifs.kind, gifs.query.clone());
        let (page, search) = (gifs.page + 1, gifs.search);
        std::thread::spawn(move || {
            let found = klipy::search(kind, &query, page).map_err(|e| e.to_string());
            in_app(move |app| {
                if app.gifs.search == search {
                    app.show_gifs(page, found);
                }
            });
        });
    }

    fn show_gifs(&mut self, page: u32, found: Result<(Vec<Hit>, bool), String>) {
        let gifs = &mut self.gifs;
        gifs.loading = false;
        match found {
            Ok((hits, more)) => {
                (gifs.page, gifs.has_more) = (page, more);
                hits.into_iter().for_each(|hit| gifs.add(hit));
                let height = gifs.columns.iter().copied().fold(0.0, f32::max);
                self.ui.set_gifs_height(height);
                self.ui.set_gifs_note("Nothing found".into());
            }
            Err(reason) => {
                gifs.has_more = false;
                let text = format!("KLIPY is not available: {reason}");
                self.ui.set_gifs_note(text.into());
            }
        }
    }

    fn show_gif_categories(&mut self, kind: usize) {
        let known = self.gifs.categories.get(&kind);
        let names = known.into_iter().flatten().map(|(name, _)| name.into());
        let names: Vec<SharedString> = names.collect();
        self.ui
            .set_gif_categories(ModelRc::new(VecModel::from(names)));
        if known.is_none() {
            // Nur einmal fragen, zur Not geht es ohne.
            self.gifs.categories.insert(kind, Vec::new());
            std::thread::spawn(move || {
                if let Ok(found) = klipy::categories(kind) {
                    in_app(move |app| {
                        app.gifs.categories.insert(kind, found);
                        if app.gifs.kind == kind {
                            app.show_gif_categories(kind);
                        }
                    });
                }
            });
        }
    }

    /// Kommt laufend für jede sichtbare Kachel.
    fn want_gif(&mut self, i: usize) {
        let scale = self.ui.window().scale_factor();
        let Some(shown) = self.gifs.shown.row_data(i) else {
            return;
        };
        let room = |side: f32| (side * scale).ceil() as u32;
        let room: Room = (room(shown.width), room(shown.height));
        let search = self.gifs.search;
        let show = move |pixels| in_app(move |app| app.show_gif_frame(search, i, pixels));
        let Some(tile) = self.gifs.tiles.get_mut(i) else {
            return;
        };
        if let Some(data) = &tile.animation {
            if !tile.life.is_over() {
                tile.life.extend();
            } else if is_in_foreground() {
                tile.life = Life::default();
                tile.life.extend();
                pictures::play(data.clone(), room, tile.life.clone(), show);
            }
        } else if !tile.loading {
            tile.loading = true;
            let url = tile.hit.small.url.clone();
            std::thread::spawn(move || {
                let Ok(data) = klipy::load(&url) else { return };
                if let Some(pixels) = pictures::decode(&data, room) {
                    show(pixels);
                }
                if pictures::is_animated(&data) {
                    in_app(move |app| {
                        let gifs = &mut app.gifs;
                        if gifs.search == search
                            && let Some(tile) = gifs.tiles.get_mut(i)
                        {
                            tile.animation = Some(data.into());
                        }
                    });
                }
            });
        }
    }

    fn show_gif_frame(&mut self, search: u64, i: usize, pixels: Pixels) {
        if self.gifs.search == search
            && let Some(mut tile) = self.gifs.shown.row_data(i)
        {
            (tile.picture, tile.loaded) = (Image::from_rgba8(pixels), true);
            self.gifs.shown.set_row_data(i, tile);
        }
    }
}
