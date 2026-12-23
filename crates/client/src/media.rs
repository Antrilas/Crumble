//! Dateien und Bilder im Chat: anhängen, anzeigen, vergrößern, speichern.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use claudecord_client::klipy::{self, Picture};
use claudecord_client::transfer::{Source, Step};
use protocol::{ChannelId, ChannelKind, File, FileId, MAX_FILE, MAX_FILES, clean_file_name};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};

use crate::app::{App, is_in_foreground, sync, with_app};
use crate::clipboard::{self, Content};
use crate::pictures::{self, Life, Pixels, Room};
use crate::{Attachment, ChatRow, MainWindow, dialogs, editor};

/// Größte Anzeige eines Bildes im Chat.
const SHOWN: (f32, f32) = (400.0, 300.0);
/// Größte Anzeige in der Vollansicht, in echten Pixeln.
const VIEWER: Room = (2560, 1600);
const THUMBNAIL: Room = (72, 72);
/// So viele Vorschauen bleiben im Speicher.
const MAX_PREVIEWS: usize = 40;
/// Größere bewegte Bilder laufen erst in der Vollansicht.
const MAX_AUTOPLAY: u64 = 10_000_000;

struct Upload {
    key: u64,
    name: String,
    size: u64,
    source: Source,
    thumbnail: Image,
    percent: u8,
    file: Option<File>,
    error: Option<String>,
}

#[derive(Default)]
struct Preview {
    image: Option<Image>,
    /// Bis die Antwort da ist, nicht noch einmal fragen.
    loading: bool,
    failed: bool,
    /// Bleibt stehen, weil der Inhalt nicht kam.
    frozen: bool,
    /// Inhalt eines bewegten Bildes.
    animation: Option<Arc<[u8]>>,
    life: Life,
    since: Option<Instant>,
}

#[derive(Default)]
struct Viewer {
    file: Option<File>,
    life: Life,
}

pub struct Media {
    /// Über dem Schreibfeld.
    uploads: Vec<Upload>,
    /// Dasselbe für die Channels, die gerade nicht zu sehen sind.
    drafts: HashMap<ChannelId, Vec<Upload>>,
    /// Abgeschickt, aber noch nicht ganz hochgeladen, nach dem Schlüssel der Nachricht.
    queued: HashMap<i64, Vec<Upload>>,
    last_key: u64,
    previews: HashMap<FileId, Preview>,
    /// Was unter dem Namen einer Datei steht, und wo sie liegt, wenn sie gespeichert ist.
    saves: HashMap<FileId, (String, Option<PathBuf>)>,
    viewer: Viewer,
    attachments: Rc<VecModel<Attachment>>,
}

pub fn connect(ui: &MainWindow) -> Media {
    let attachments = Rc::<VecModel<_>>::default();
    ui.set_attachments(ModelRc::from(attachments.clone()));
    ui.on_choose_files(|| dialogs::choose_files(App::attach_files));
    ui.on_remove_attachment(|key| with_app(move |app| app.remove_attachment(key as u64)));
    ui.on_wanted(|id| with_app(move |app| app.want(id as FileId)));
    ui.on_open_file(|id| with_app(move |app| app.open_file(id as FileId)));
    ui.on_save_file(|id| with_app(move |app| app.save_file(id as FileId)));
    ui.on_close_viewer(|| with_app(App::close_viewer));
    // Im Markdown-Feld fügt Slint Text selbst ein.
    ui.on_paste_files(|| match clipboard::read() {
        None | Some(Content::Text(_)) => false,
        Some(content) => {
            with_app(|app| app.paste_content(content));
            true
        }
    });
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, event| {
        let hovering = match event {
            WindowEvent::HoveredFile(_) => true,
            WindowEvent::DroppedFile(path) => {
                let path = path.clone();
                with_app(move |app| app.attach_files(vec![path]));
                false
            }
            WindowEvent::HoveredFileCancelled => false,
            _ => return EventResult::Propagate,
        };
        if let Some(ui) = weak.upgrade() {
            ui.set_dropping(hovering && ui.get_registered());
        }
        EventResult::Propagate
    });
    Media {
        uploads: Vec::new(),
        drafts: HashMap::new(),
        queued: HashMap::new(),
        last_key: 0,
        previews: HashMap::new(),
        saves: HashMap::new(),
        viewer: Viewer::default(),
        attachments,
    }
}

impl Media {
    fn all_uploads(&mut self) -> impl Iterator<Item = &mut Upload> {
        self.uploads
            .iter_mut()
            .chain(self.drafts.values_mut().flatten())
            .chain(self.queued.values_mut().flatten())
    }

    /// Was im einen Channel angehängt ist, bleibt dort.
    pub fn switch(&mut self, old: ChannelId, new: ChannelId) {
        let next = self.drafts.remove(&new).unwrap_or_default();
        self.drafts
            .insert(old, std::mem::replace(&mut self.uploads, next));
    }

    pub fn has_failed(&self) -> bool {
        self.uploads.iter().any(|u| u.error.is_some())
    }

    pub fn has_attachments(&self) -> bool {
        !self.uploads.is_empty()
    }

    /// Alles, was zur alten Anmeldung gehört.
    pub fn clear(&mut self) {
        self.previews.values().for_each(|p| p.life.stop());
        self.uploads.clear();
        self.drafts.clear();
        self.queued.clear();
        self.previews.clear();
        self.saves.clear();
        self.attachments.clear();
    }

    /// Zeilen für die Dateien einer Nachricht.
    pub fn rows(&self, base: &ChatRow, files: &[File]) -> Vec<ChatRow> {
        let row = |file: &File| {
            let mut row = ChatRow {
                attached: true,
                file: file.id as i32,
                file_name: file.name.as_str().into(),
                file_note: match self.saves.get(&file.id) {
                    Some((note, _)) => note.as_str().into(),
                    None => size_text(file.size).into(),
                },
                ..base.clone()
            };
            let preview = self.previews.get(&file.id);
            if let Some(picture) = file.picture
                && !preview.is_some_and(|p| p.failed)
            {
                row.show_picture(picture.width, picture.height);
                row.animated = plays_in_chat(file);
                row.still = picture.animated && !row.animated;
                if let Some(image) = preview.and_then(|p| p.image.clone()) {
                    row.picture = image;
                    row.loaded = true;
                }
            }
            row
        };
        files.iter().map(row).collect()
    }

    /// Zeile für ein Bild von Klipy. Statt des Textes steht dort die Adresse.
    pub fn gif_row(&self, base: &ChatRow, picture: &Picture) -> ChatRow {
        let id = gif_id(&picture.url);
        let title = match &picture.title[..] {
            "" => "GIF",
            title => title,
        };
        let mut row = ChatRow {
            attached: true,
            gif: true,
            file: id,
            file_name: title.into(),
            file_note: "Not available on KLIPY".into(),
            plain: picture.url.as_str().into(),
            ..base.clone()
        };
        let preview = self.previews.get(&(id as FileId));
        if !preview.is_some_and(|p| p.failed) {
            row.show_picture(picture.width, picture.height);
            row.animated = true;
            if let Some(image) = preview.and_then(|p| p.image.clone()) {
                row.picture = image;
                row.loaded = true;
            }
        }
        row
    }

    /// Zeilen einer Nachricht, deren Dateien noch hochladen.
    pub fn queued_rows(&self, base: &ChatRow, key: i64) -> Vec<ChatRow> {
        let uploads = self.queued.get(&key).into_iter().flatten();
        let rows = uploads.map(|u| ChatRow {
            attached: true,
            file_name: u.name.as_str().into(),
            file_note: format!("Uploading {} %", u.percent).into(),
            ..base.clone()
        });
        rows.collect()
    }
}

impl ChatRow {
    fn show_picture(&mut self, width: u32, height: u32) {
        let (width, height) = (width as f32, height as f32);
        let shrink = (SHOWN.0 / width).min(SHOWN.1 / height).min(1.0);
        self.is_picture = true;
        self.picture_width = (width * shrink).max(24.0);
        self.picture_height = (height * shrink).max(24.0);
    }
}

/// Dateien vom Server haben positive Nummern, Bilder von Klipy negative.
fn gif_id(url: &str) -> i32 {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    -((hasher.finish() & 0x3fff_ffff) as i32) - 1
}

impl App {
    pub fn paste(&mut self) {
        if let Some(content) = clipboard::read() {
            self.paste_content(content);
        }
    }

    fn paste_content(&mut self, content: Content) {
        match content {
            Content::Text(text) => editor::insert(&text),
            Content::Files(files) => self.attach_files(files),
            Content::Image(data) => {
                self.ui.set_notice(Default::default());
                let size = data.len() as u64;
                self.attach("image.png".into(), size, Source::Data(data.into()));
                self.show_attachments();
            }
        }
    }

    pub fn attach_files(&mut self, files: Vec<PathBuf>) {
        if !self.ui.get_registered() {
            return;
        }
        self.ui.set_notice(Default::default());
        for path in files {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = clean_file_name(&name);
            match std::fs::metadata(&path) {
                Ok(info) if info.is_file() => {
                    self.attach(name, info.len(), Source::Path(path));
                }
                Ok(_) => self.notice(format!("{name} is a folder. Only files can be sent.")),
                Err(e) => self.notice(format!("Cannot read {name}: {e}")),
            }
        }
        self.show_attachments();
        self.ui.invoke_focus_input();
    }

    fn notice(&self, text: String) {
        self.ui.set_notice(text.into());
    }

    fn attach(&mut self, name: String, size: u64, source: Source) {
        if size > MAX_FILE {
            return self.notice(format!("{name} is larger than 50 MB."));
        }
        if self.media.uploads.len() >= MAX_FILES {
            return self.notice(format!("A message can have up to {MAX_FILES} files."));
        }
        self.media.last_key += 1;
        let key = self.media.last_key;
        let content = source.clone();
        std::thread::spawn(move || {
            let data: Arc<[u8]> = match content {
                Source::Data(data) => data,
                Source::Path(path) => match std::fs::read(path) {
                    Ok(data) => data.into(),
                    Err(_) => return,
                },
            };
            if let Some(pixels) = pictures::decode(&data, THUMBNAIL) {
                in_app(move |app| {
                    let upload = app.media.all_uploads().find(|u| u.key == key);
                    if let Some(upload) = upload {
                        upload.thumbnail = Image::from_rgba8(pixels);
                    }
                    app.show_attachments();
                });
            }
        });
        if self.state.online {
            self.with_session(|s| s.upload(key, name.clone(), source.clone()));
        }
        self.media.uploads.push(Upload {
            key,
            name,
            size,
            source,
            thumbnail: Image::default(),
            percent: 0,
            file: None,
            error: None,
        });
    }

    /// Nach einem Netzabbruch beginnt alles Unfertige von vorn.
    pub fn restart_transfers(&mut self) {
        let mut again = Vec::new();
        for upload in self.media.all_uploads() {
            if upload.file.is_none() && upload.error.is_none() {
                upload.percent = 0;
                again.push((upload.key, upload.name.clone(), upload.source.clone()));
            }
        }
        for (key, name, source) in again {
            self.with_session(|s| s.upload(key, name, source));
        }
        for (id, preview) in &mut self.media.previews {
            // Klipy läuft nicht über diese Verbindung, war ohne Netz aber auch weg.
            match *id > 0 {
                true => preview.loading = false,
                false => preview.failed = false,
            }
        }
    }

    /// Abgebrochene Downloads kommen nicht von selbst wieder.
    pub fn stop_saves(&mut self) {
        for (note, path) in self.media.saves.values_mut() {
            if path.is_none() {
                *note = "Not saved: the connection was lost".into();
            }
        }
    }

    fn remove_attachment(&mut self, key: u64) {
        self.with_session(|s| s.cancel(key));
        self.media.uploads.retain(|u| u.key != key);
        self.ui.set_notice(Default::default());
        self.show_attachments();
        self.ui.invoke_focus_input();
    }

    pub fn show_attachments(&self) {
        let chips = self.media.uploads.iter().map(|u| Attachment {
            key: u.key as i32,
            name: u.name.as_str().into(),
            note: match (&u.error, &u.file) {
                (Some(error), _) => error.as_str().into(),
                (_, Some(_)) => size_text(u.size).into(),
                _ => format!("{} %", u.percent).into(),
            },
            failed: u.error.is_some(),
            progress: match u.file {
                Some(_) => 1.0,
                None => u.percent as f32 / 100.0,
            },
            has_picture: u.thumbnail.size().width > 0,
            picture: u.thumbnail.clone(),
        });
        sync(&self.media.attachments, chips.collect());
        self.ui.set_has_failed(self.media.has_failed());
    }

    /// Hängt alles Ausgewählte an die Nachricht `key`.
    pub fn queue_attachments(&mut self, key: i64) {
        let uploads = std::mem::take(&mut self.media.uploads);
        self.media.queued.insert(key, uploads);
        self.show_attachments();
        self.send_ready();
    }

    fn send_ready(&mut self) {
        let is_ready = |u: &Upload| u.file.is_some();
        let queued = self.media.queued.iter();
        let ready = queued.filter(|(_, uploads)| uploads.iter().all(is_ready));
        let ready: Vec<_> = ready.map(|(key, _)| *key).collect();
        for key in ready {
            let uploads = self.media.queued.remove(&key).unwrap_or_default();
            let files = uploads.into_iter().filter_map(|u| u.file).collect();
            let post = self.state.complete(key, files);
            if self.state.online {
                self.send(post);
            }
        }
    }

    pub fn upload_step(&mut self, key: u64, step: Step<File>) {
        let Some(upload) = self.media.all_uploads().find(|u| u.key == key) else {
            return;
        };
        match step {
            Step::Progress(percent) => upload.percent = percent,
            Step::Done(file) => {
                // Der Server hat Bilder von Angaben zum Ort befreit, sie sind also kleiner.
                upload.size = file.size;
                upload.file = Some(file);
                self.send_ready();
            }
            Step::Failed(reason) => {
                let mut text = format!("{}: {reason}", upload.name);
                upload.error = Some(reason);
                if let Some(channel) = self.return_failed(key) {
                    text += &format!(". Your message is waiting in {channel}.");
                }
                self.notice(text);
            }
        }
        self.show_attachments();
        self.show_follow();
    }

    /// Eine schon abgeschickte Nachricht kommt zurück ins Schreibfeld ihres Channels. Der Name
    /// des Channels, wenn er gerade nicht zu sehen ist.
    fn return_failed(&mut self, key: u64) -> Option<String> {
        let mut queued = self.media.queued.iter();
        let found = queued.find(|(_, uploads)| uploads.iter().any(|u| u.key == key));
        let message = *found?.0;
        let uploads = self.media.queued.remove(&message).unwrap_or_default();
        let (channel, text) = self.state.take_back(message)?;
        if channel == self.state.selected {
            self.media.uploads.extend(uploads);
            self.ui.invoke_restore_text(text.into());
            return None;
        }
        let waiting = self.media.drafts.entry(channel).or_default();
        waiting.extend(uploads);
        self.put_back(channel, text);
        let channel = self.state.channels.iter().find(|c| c.info.id == channel)?;
        Some(match channel.info.kind {
            ChannelKind::Direct => format!("the chat with {}", channel.info.name),
            _ => format!("#{}", channel.info.name),
        })
    }

    fn file(&self, id: FileId) -> Option<File> {
        self.state.current()?.file(id).cloned()
    }

    /// Kommt laufend für jedes sichtbare Bild, das noch fehlt oder sich bewegt.
    fn want(&mut self, id: FileId) {
        let is_animated = match id > 0 {
            true => match self.file(id) {
                Some(file) => plays_in_chat(&file),
                None => return,
            },
            false => true,
        };
        let room = self.picture_room();
        let preview = self.media.previews.entry(id).or_default();
        let mut request = None;
        if preview.image.is_none() && !preview.loading && !preview.failed {
            request = Some(true);
        } else if preview.image.is_some() && is_animated && !preview.frozen && is_in_foreground() {
            match &preview.animation {
                None if !preview.loading => request = Some(false),
                None => {}
                Some(_) if !preview.life.is_over() => preview.life.extend(),
                Some(data) => {
                    let life = Life::default();
                    life.extend();
                    preview.life = life.clone();
                    pictures::play(data.clone(), room, life, move |pixels| {
                        in_app(move |app| app.show_frame(id, pixels));
                    });
                }
            }
        }
        if id < 0 {
            if request == Some(true) {
                preview.loading = true;
                self.load_gif(id);
            }
            return;
        }
        if let Some(small) = request
            && self.state.online
        {
            preview.loading = true;
            self.with_session(|s| s.load(id, small));
        }
    }

    /// Erst das Standbild, danach läuft es wie jedes andere bewegte Bild.
    fn load_gif(&self, id: FileId) {
        let Some(row) = self.rows.iter().find(|r| r.file as FileId == id) else {
            return;
        };
        let (url, room) = (row.plain.to_string(), self.picture_room());
        std::thread::spawn(move || {
            let data = klipy::load(&url).unwrap_or_default();
            let pixels = pictures::decode(&data, room);
            let moving = pictures::is_animated(&data).then(|| Arc::<[u8]>::from(data));
            in_app(move |app| {
                if let Some(preview) = app.media.previews.get_mut(&id) {
                    preview.frozen = moving.is_none();
                    preview.animation = moving;
                }
                app.show_preview_picture(id, pixels);
            });
        });
    }

    fn picture_room(&self) -> Room {
        let scale = self.ui.window().scale_factor();
        ((SHOWN.0 * scale) as u32, (SHOWN.1 * scale) as u32)
    }

    fn show_frame(&mut self, id: FileId, pixels: Pixels) {
        let Some(preview) = self.media.previews.get_mut(&id) else {
            return;
        };
        let image = Image::from_rgba8(pixels);
        preview.image = Some(image.clone());
        // Nur diese Zeilen, sonst entstünde für jedes Bild der ganze Verlauf neu.
        for row in 0..self.rows.row_count() {
            if let Some(mut data) = self.rows.row_data(row)
                && data.file as FileId == id
            {
                (data.picture, data.loaded) = (image.clone(), true);
                self.rows.set_row_data(row, data);
            }
        }
    }

    pub fn loaded(&mut self, id: FileId, small: bool, result: Result<Vec<u8>, String>) {
        let data: Arc<[u8]> = match result {
            Ok(data) => data.into(),
            Err(reason) => {
                if let Some(preview) = self.media.previews.get_mut(&id) {
                    preview.loading = false;
                    // Dann erscheint sie als gewöhnliche Datei.
                    preview.failed |= small;
                    preview.frozen |= !small;
                }
                if !small && self.is_viewing(id) {
                    self.ui.set_viewer_note(reason.into());
                }
                return self.show_follow();
            }
        };
        if small {
            let room = self.picture_room();
            std::thread::spawn(move || {
                let pixels = pictures::decode(&data, room);
                in_app(move |app| app.show_preview_picture(id, pixels));
            });
            return;
        }
        if let Some(preview) = self.media.previews.get_mut(&id) {
            preview.loading = false;
            let file = self.state.current().and_then(|c| c.file(id));
            if file.is_some_and(|f| f.picture.is_some_and(|p| p.can_move())) {
                preview.animation = Some(data.clone());
            }
        }
        if self.is_viewing(id) {
            self.view(id, data);
        }
    }

    fn show_preview_picture(&mut self, id: FileId, pixels: Option<Pixels>) {
        let Some(preview) = self.media.previews.get_mut(&id) else {
            return;
        };
        preview.loading = false;
        preview.failed = pixels.is_none();
        preview.image = pixels.map(Image::from_rgba8);
        preview.since = Some(Instant::now());
        // Verdrängte lädt `want` neu, sobald sie wieder zu sehen sind.
        while self
            .media
            .previews
            .values()
            .filter(|p| p.image.is_some())
            .count()
            > MAX_PREVIEWS
        {
            let previews = self.media.previews.iter();
            let oldest = previews
                .filter(|(_, p)| p.image.is_some())
                .min_by_key(|(_, p)| p.since)
                .map(|(id, _)| *id);
            if let Some(old) = oldest.and_then(|id| self.media.previews.remove(&id)) {
                old.life.stop();
            }
        }
        self.show_follow();
    }

    fn is_viewing(&self, id: FileId) -> bool {
        self.media.viewer.file.as_ref().is_some_and(|f| f.id == id)
    }

    /// Bilder groß zeigen, alles andere speichern.
    fn open_file(&mut self, id: FileId) {
        let Some(file) = self.file(id) else { return };
        let preview = self.media.previews.get(&id);
        let image = preview.and_then(|p| p.image.clone());
        let (Some(picture), Some(image)) = (file.picture, image) else {
            return match self.media.saves.get(&id) {
                Some((_, Some(path))) => dialogs::reveal(path),
                _ => self.save_file(id),
            };
        };
        let animation = preview.and_then(|p| p.animation.clone());
        self.ui.set_viewer_image(image);
        self.ui.set_viewer_width(picture.width as f32);
        self.ui.set_viewer_height(picture.height as f32);
        self.ui.set_viewer_name(file.name.as_str().into());
        self.ui.set_viewer_note(size_text(file.size).into());
        self.ui.set_viewer_file(id as i32);
        self.ui.set_viewer_open(true);
        self.media.viewer = Viewer {
            file: Some(file),
            life: Life::default(),
        };
        match animation {
            Some(data) => self.view(id, data),
            None => self.with_session(|s| s.load(id, false)),
        }
    }

    fn view(&mut self, id: FileId, data: Arc<[u8]>) {
        let viewer = &self.media.viewer;
        let picture = viewer.file.as_ref().and_then(|f| f.picture);
        let show = move |pixels| {
            in_app(move |app| {
                if app.is_viewing(id) {
                    app.ui.set_viewer_image(Image::from_rgba8(pixels));
                }
            });
        };
        if picture.is_some_and(|p| p.can_move()) {
            viewer.life.extend_forever();
            pictures::play(data, VIEWER, viewer.life.clone(), show);
        } else {
            std::thread::spawn(move || {
                if let Some(pixels) = pictures::decode(&data, VIEWER) {
                    show(pixels);
                }
            });
        }
    }

    pub fn close_viewer(&mut self) {
        self.media.viewer.life.stop();
        self.media.viewer = Viewer::default();
        self.ui.set_viewer_open(false);
        self.ui.set_viewer_image(Image::default());
        self.ui.invoke_focus_input();
    }

    fn save_file(&mut self, id: FileId) {
        let Some(file) = self.file(id) else { return };
        // Der Name kommt vom Server, hier noch einmal prüfen.
        dialogs::choose_target(clean_file_name(&file.name), move |app, path| {
            if !app.state.online {
                return app.notice("Not saved, there is no connection.".into());
            }
            app.set_save_note(id, "Saving …".into(), None);
            app.with_session(|s| s.save(id, path));
        });
    }

    pub fn save_step(&mut self, id: FileId, step: Step<PathBuf>) {
        match step {
            Step::Progress(percent) => {
                self.set_save_note(id, format!("Saving {percent} %"), None);
            }
            Step::Done(path) => {
                let note = "Saved. Click to show in folder.";
                self.set_save_note(id, note.into(), Some(path));
            }
            Step::Failed(reason) => self.set_save_note(id, format!("Not saved: {reason}"), None),
        }
    }

    fn set_save_note(&mut self, id: FileId, note: String, path: Option<PathBuf>) {
        if self.is_viewing(id) {
            let text = note.split(". Click").next().unwrap_or_default();
            self.ui.set_viewer_note(text.into());
        }
        self.media.saves.insert(id, (note, path));
        self.show_follow();
    }

    /// Gelöschte Nachrichten nehmen ihre Bilder mit.
    pub fn forget_files(&mut self, files: &[File]) {
        let ids: HashSet<_> = files.iter().map(|f| f.id).collect();
        for id in &ids {
            if let Some(preview) = self.media.previews.remove(id) {
                preview.life.stop();
            }
            self.media.saves.remove(id);
            if self.is_viewing(*id) {
                self.close_viewer();
            }
        }
    }
}

fn plays_in_chat(file: &File) -> bool {
    file.size <= MAX_AUTOPLAY && file.picture.is_some_and(|p| p.can_move())
}

pub fn in_app(work: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(work));
}

fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}
