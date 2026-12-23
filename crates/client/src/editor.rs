//! Das Schreibfeld mit sichtbarer Formatierung.
//!
//! Slint kann formatierten Text zeigen, aber nicht bearbeiten. Darum liegt über dem Schreibfeld
//! ein Rich Edit von Windows. Gibt es kein echtes Fenster, etwa beim Testen, bleibt das Feld für
//! Markdown.

use std::cell::{Cell, OnceCell, RefCell};
use std::io::Cursor;
use std::ptr::null_mut;

use audio::device::Error;
use claudecord_client::markdown::{self, Kind, Line, Style};
use claudecord_client::smilies::{self, SMILIES};
use image::{GenericImageView, ImageFormat};
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWM_BB_ENABLE, DWM_BLURBEHIND, DwmEnableBlurBehindWindow};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateFontW, DT_NOPREFIX, DT_SINGLELINE, DeleteObject, DrawTextW, GetDC,
    HGDIOBJ, InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::LoadLibraryW;
use windows::Win32::UI::Controls::RichEdit::*;
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Controls::{
    EM_EMPTYUNDOBUFFER, EM_GETSEL, EM_REPLACESEL, EM_SCROLLCARET, EM_SETSEL, NMHDR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SHCreateMemStream, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, HSTRING, Interface, PCWSTR, w};

use crate::app::{App, pretends_front, with_app};
use crate::{Format, MainWindow};

/// Schriftgrößen in Punkt, 0 ist normaler Text. Der Chat zeigt dieselben Größen.
const SIZES: [f32; 4] = [10.5, 16.5, 14.25, 12.0];
const BACKGROUND: u32 = 0x39_2D_26; // Wie `Theme.raised`, hier in der Reihenfolge BGR.
const TEXT: u32 = 0xF8_F2_EE;
const DIM: u32 = 0xB6_A5_9A;
/// Kantenlänge eines Smileys und wie weit er über die Grundlinie ragt, in 1/100 mm.
const SMILEY: (i32, i32) = (530, 410);
/// Rich Edit setzt für jedes Bild dieses Zeichen. Welcher Smiley es ist, steht in der
/// Schriftfarbe, die an einem Bild nicht zu sehen ist.
const OBJECT: u16 = 0xFFFC;
const SMILEY_COLOR: i32 = 0x01_00_00;
/// Abstand des Texts vom Listenzeichen, in Punkt.
const INDENT: f32 = 16.0;

const ON: i32 = tomTrue.0;
const OFF: i32 = 0;

struct Editor {
    window: HWND,
    parent: HWND,
    document: ITextDocument,
    /// Beim Füllen von außen gehen keine Meldungen an die App.
    loading: Cell<bool>,
    hint: RefCell<HSTRING>,
    pictures: Vec<Vec<u8>>,
    scale: Cell<f32>,
    /// Ein Feld von Slint hat die Tastatur, bis das Schreibfeld sie ausdrücklich zurückbekommt.
    yielded: Cell<bool>,
}

thread_local! {
    static EDITOR: OnceCell<Editor> = const { OnceCell::new() };
}

fn with<T>(work: impl FnOnce(&Editor) -> T) -> Option<T> {
    EDITOR.with(|e| e.get().map(work))
}

/// Führt etwas aus, nachdem Windows die laufende Nachricht verarbeitet hat.
fn later(work: fn(&mut App)) {
    let _ = slint::invoke_from_event_loop(move || with_app(work));
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Bold,
    Italic,
    Strike,
    Heading,
    Bullets,
    Numbers,
}

/// Legt das Feld an, sobald es das Fenster gibt.
pub fn connect(ui: &MainWindow) {
    let weak = ui.as_weak();
    let _ = slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(window) = ui.window().winit_window().await else {
            return;
        };
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        make_opaque(HWND(handle.hwnd.get() as _));
        if let Ok(editor) = Editor::new(HWND(handle.hwnd.get() as _)) {
            let _ = EDITOR.with(|e| e.set(editor));
            with_app(|app| app.editor_ready());
        }
    });
}

/// Slint legt jedes Fenster durchsichtig an. Das Schreibfeld zeichnet aber Windows, ohne Angabe zur
/// Deckkraft, und dann schienen die Fenster dahinter durch.
fn make_opaque(window: HWND) {
    let off = DWM_BLURBEHIND {
        dwFlags: DWM_BB_ENABLE,
        ..Default::default()
    };
    let _ = unsafe { DwmEnableBlurBehindWindow(window, &off) };
}

/// Lage in Pixeln des Bildschirms, bezogen auf das Fenster. Ohne sie ist das Feld verborgen.
pub fn place(area: Option<[i32; 4]>, scale: f32) {
    with(|e| unsafe {
        let had_focus = GetFocus() == e.window;
        let Some([x, y, width, height]) = area else {
            if had_focus {
                let _ = SetFocus(Some(e.parent));
            }
            let _ = ShowWindow(e.window, SW_HIDE);
            return;
        };
        if e.scale.replace(scale) != scale {
            let _ = InvalidateRect(Some(e.window), None, true);
        }
        let was_visible = IsWindowVisible(e.window).as_bool();
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(e.window, Some(HWND_TOP), x, y, width, height, flags);
        if !was_visible && !e.yielded.get() {
            e.focus();
        }
    });
}

pub fn focus() {
    with(Editor::focus);
}

/// Gibt die Tastatur an die Felder von Slint ab.
pub fn unfocus() {
    with(|e| unsafe {
        e.yielded.set(true);
        if GetFocus() == e.window {
            let _ = SetFocus(Some(e.parent));
        }
    });
}

/// Das Fenster der App, für Dialoge davor.
pub fn window() -> HWND {
    with(|e| e.parent).unwrap_or_default()
}

/// Der graue Text im leeren Feld.
pub fn set_hint(hint: &str) {
    with(|e| {
        *e.hint.borrow_mut() = HSTRING::from(hint);
        let _ = unsafe { InvalidateRect(Some(e.window), None, true) };
    });
}

pub fn load(markdown: &str) {
    with(|e| {
        e.loading.set(true);
        let _ = e.load(&markdown::parse(markdown));
        if markdown.is_empty() {
            // Die nächste Nachricht beginnt ohne Formatierung.
            let _ = e.reset_style();
        }
        e.loading.set(false);
        e.request_height();
    });
    later(App::show_format);
}

/// Der Inhalt als Markdown.
pub fn read() -> Option<String> {
    let lines = with(Editor::read)?.ok()?;
    Some(markdown::write(&lines))
}

pub fn format(action: Action) {
    with(|e| {
        let _ = e.format(action);
        e.focus();
    });
    later(App::show_format);
}

pub fn current_format() -> Option<Format> {
    with(Editor::current_format)?.ok()
}

pub fn insert(text: &str) {
    with(|e| e.insert(&text.replace("\r\n", "\r").replace('\n', "\r")));
}

/// Fügt einen Smiley ein.
pub fn insert_smiley(index: usize) {
    with(|e| {
        let _ = e.replace_selection(index);
        e.focus();
    });
}

/// Die Bilder für Rich Edit, einzeln als PNG.
fn pictures() -> Option<Vec<Vec<u8>>> {
    let strip = image::load_from_memory(include_bytes!("../ui/smilies.png")).ok()?;
    let size = strip.height();
    let picture = |i| {
        let mut png = Cursor::new(Vec::new());
        let picture = strip.view(i * size, 0, size, size).to_image();
        picture.write_to(&mut png, ImageFormat::Png).ok()?;
        Some(png.into_inner())
    };
    (0..SMILIES.len() as u32).map(picture).collect()
}

impl Editor {
    fn new(parent: HWND) -> Result<Self, Error> {
        unsafe {
            LoadLibraryW(w!("Msftedit.dll"))?;
            let style = (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32 | ES_NOOLEDRAGDROP;
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                MSFTEDIT_CLASS,
                PCWSTR::null(),
                WS_CHILD | WS_VSCROLL | WINDOW_STYLE(style),
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                None,
                None,
            )?;
            let mut ole = null_mut::<std::ffi::c_void>();
            send(window, EM_GETOLEINTERFACE, 0, &raw mut ole as isize);
            if ole.is_null() {
                return Err("Rich Edit has no document".into());
            }
            let document: ITextDocument = IRichEditOle::from_raw(ole).cast()?;
            send(window, EM_SETBKGNDCOLOR, 0, BACKGROUND as isize);
            let events = ENM_CHANGE | ENM_SELCHANGE | ENM_REQUESTRESIZE;
            send(window, EM_SETEVENTMASK, 0, events as isize);
            // Dunkler Rollbalken.
            let _ = SetWindowTheme(window, w!("DarkMode_Explorer"), PCWSTR::null());
            let _ = SetWindowSubclass(window, Some(on_message), 1, 0);
            let _ = SetWindowSubclass(parent, Some(on_parent_message), 1, 0);
            let editor = Self {
                window,
                parent,
                document,
                loading: Cell::new(true),
                hint: RefCell::default(),
                pictures: pictures().unwrap_or_default(),
                scale: Cell::new(1.0),
                yielded: Cell::new(false),
            };
            editor.set_defaults();
            editor.loading.set(false);
            Ok(editor)
        }
    }

    fn reset_style(&self) -> windows::core::Result<()> {
        unsafe {
            // Auch das letzte Zeilenende, von dort übernimmt Rich Edit den Stil.
            let all = self.range(0, i32::MAX)?.GetFont()?;
            for font in [all, self.document.GetSelection()?.GetFont()?] {
                font.SetBold(OFF)?;
                font.SetItalic(OFF)?;
                font.SetStrikeThrough(OFF)?;
                font.SetSize(SIZES[0])?;
            }
        }
        Ok(())
    }

    fn set_defaults(&self) {
        let mut format = CHARFORMATW {
            cbSize: size_of::<CHARFORMATW>() as u32,
            dwMask: CFM_FACE | CFM_SIZE | CFM_COLOR | CFM_BOLD | CFM_ITALIC | CFM_STRIKEOUT,
            yHeight: (SIZES[0] * 20.0) as i32,
            crTextColor: COLORREF(TEXT),
            ..Default::default()
        };
        for (to, from) in format.szFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *to = from;
        }
        let format = &raw const format as isize;
        for scope in [SCF_DEFAULT, SCF_ALL] {
            send(self.window, EM_SETCHARFORMAT, scope as usize, format);
        }
    }

    fn focus(&self) {
        self.yielded.set(false);
        unsafe {
            let front = GetForegroundWindow() == self.parent || pretends_front();
            if IsWindowVisible(self.window).as_bool() && front {
                let _ = SetFocus(Some(self.window));
            }
        }
    }

    fn request_height(&self) {
        send(self.window, EM_REQUESTRESIZE, 0, 0);
    }

    /// Ein Zeilenende ist hier immer `\r`.
    fn insert(&self, text: &str) {
        self.use_text_color();
        let text = HSTRING::from(text);
        send(self.window, EM_REPLACESEL, 1, text.as_ptr() as isize);
    }

    /// Neben einem Smiley übernähme neuer Text sonst dessen Farbe.
    fn use_text_color(&self) {
        let set = || unsafe {
            let font = self.document.GetSelection()?.GetFont()?;
            if font.GetForeColor()? != TEXT as i32 {
                font.SetForeColor(TEXT as i32)?;
            }
            Ok::<_, windows::core::Error>(())
        };
        let _ = set();
    }

    /// Setzt ein Bild an die Stelle dieses Bereichs.
    fn put_smiley(&self, start: i32, end: i32, index: usize) -> windows::core::Result<()> {
        let Some(picture) = self.pictures.get(index) else {
            return Ok(());
        };
        unsafe {
            let range = self.range(start, end)?;
            range.SetText(&BSTR::new())?;
            let stream = SHCreateMemStream(Some(picture));
            let name = BSTR::from(SMILIES[index].0);
            let range: ITextRange2 = range.cast()?;
            range.InsertImage(SMILEY.0, SMILEY.0, SMILEY.1, 0, &name, stream.as_ref())?;
            let font = self.range(start, start + 1)?.GetFont()?;
            font.SetForeColor(SMILEY_COLOR + index as i32)
        }
    }

    /// Dahinter geht es in gewöhnlicher Farbe weiter.
    fn replace_selection(&self, index: usize) -> windows::core::Result<()> {
        unsafe {
            let selection = self.document.GetSelection()?;
            let start = selection.GetStart()?;
            self.put_smiley(start, selection.GetEnd()?, index)?;
            selection.SetRange(start + 1, start + 1)?;
            selection.GetFont()?.SetForeColor(TEXT as i32)
        }
    }

    /// Macht aus einem gerade beendeten Wort wie `:)` einen Smiley.
    fn convert_word(&self) -> windows::core::Result<()> {
        unsafe {
            let selection = self.document.GetSelection()?;
            let at = selection.GetStart()?;
            if at != selection.GetEnd()? {
                return Ok(());
            }
            let before = self.range((at - 32).max(0), at)?.GetText()?;
            let text = String::from_utf16_lossy(&before);
            let word = text.rsplit(char::is_whitespace).next().unwrap_or_default();
            if let [Ok(index)] = smilies::split(word)[..] {
                let start = at - word.encode_utf16().count() as i32;
                self.put_smiley(start, at, index)?;
                selection.SetRange(start + 1, start + 1)?;
                selection.GetFont()?.SetForeColor(TEXT as i32)?;
            }
        }
        Ok(())
    }

    fn is_empty(&self) -> bool {
        unsafe { GetWindowTextLengthW(self.window) == 0 }
    }

    fn range(&self, start: i32, end: i32) -> windows::core::Result<ITextRange> {
        unsafe { self.document.Range(start, end) }
    }

    fn load(&self, lines: &[Line]) -> windows::core::Result<()> {
        unsafe {
            let _ = self.document.Freeze();
            let text: Vec<_> = lines.iter().map(Line::text).collect();
            let all = self.range(0, i32::MAX)?;
            all.GetPara()?.SetListType(tomListNone.0)?;
            all.SetText(&BSTR::from(text.join("\r")))?;
            let all = self.range(0, i32::MAX)?;
            set_list(&all.GetPara()?, tomListNone.0)?;
            self.set_defaults();
            let mut start = 0;
            // Am Ende von hinten ersetzen, dann stimmen die Stellen davor noch.
            let mut found = Vec::new();
            for line in lines {
                let length = |text: &str| text.encode_utf16().count() as i32;
                for (at, size, index) in smilies::positions(&line.text()) {
                    found.push((start + at, start + at + size, index));
                }
                let end = start + length(&line.text());
                match line.kind {
                    Kind::Text => {}
                    // Auch das Zeilenende, sonst wäre eine leere Überschrift keine.
                    Kind::Heading(level) => {
                        let font = self.range(start, end + 1)?.GetFont()?;
                        font.SetSize(SIZES[level.min(3) as usize])?;
                        font.SetBold(ON)?;
                    }
                    Kind::Bullet => {
                        set_list(&self.range(start, end)?.GetPara()?, tomListBullet.0)?;
                    }
                    Kind::Number(number) => {
                        let para = self.range(start, end)?.GetPara()?;
                        set_list(&para, NUMBERS)?;
                        para.SetListStart(number as i32)?;
                    }
                }
                for span in &line.spans {
                    let next = start + length(&span.text);
                    let font = self.range(start, next)?.GetFont()?;
                    let Style {
                        bold,
                        italic,
                        strike,
                    } = span.style;
                    if bold {
                        font.SetBold(ON)?;
                    }
                    if italic {
                        font.SetItalic(ON)?;
                    }
                    if strike {
                        font.SetStrikeThrough(ON)?;
                    }
                    start = next;
                }
                start = end + 1;
            }
            for (start, end, index) in found.into_iter().rev() {
                self.put_smiley(start, end, index)?;
            }
            let _ = self.document.Unfreeze();
            send(self.window, EM_EMPTYUNDOBUFFER, 0, 0);
            send(self.window, EM_SETSEL, i32::MAX as usize, -1);
            send(self.window, EM_SCROLLCARET, 0, 0);
        }
        Ok(())
    }

    fn read(&self) -> windows::core::Result<Vec<Line>> {
        let mut lines: Vec<Line> = Vec::new();
        unsafe {
            let text = self.range(0, i32::MAX)?.GetText()?;
            // Das letzte Zeilenende setzt Rich Edit selbst.
            let text = text.strip_suffix(&[13]).unwrap_or(&text);
            let mut start = 0;
            for part in text.split(|c| matches!(c, 11 | 13)) {
                let end = start + part.len() as i32;
                let first = self.range(start, end.min(start + 1))?;
                let list = first.GetPara()?.GetListType()? & 0xFFFF;
                let size = first.GetFont()?.GetSize()?;
                let level = (1..4).find(|i| (size - SIZES[*i]).abs() < 0.6);
                let kind = match (list, level) {
                    (1, _) => Kind::Bullet,
                    (2, _) => match lines.last().map(|l| l.kind) {
                        Some(Kind::Number(n)) => Kind::Number(n + 1),
                        _ => Kind::Number(first.GetPara()?.GetListStart()?.max(1) as u32),
                    },
                    (_, Some(level)) if !part.is_empty() => Kind::Heading(level as u8),
                    _ => Kind::Text,
                };
                let mut line = Line {
                    kind,
                    ..Line::default()
                };
                let mut at = start;
                while at < end {
                    let run = self.range(at, at)?;
                    run.MoveEnd(tomCharFormat.0, 1)?;
                    let next = run.GetEnd()?.clamp(at + 1, end);
                    let font = self.range(at, next)?.GetFont()?;
                    let style = Style {
                        bold: font.GetBold()? == ON && !matches!(kind, Kind::Heading(_)),
                        italic: font.GetItalic()? == ON,
                        strike: font.GetStrikeThrough()? == ON,
                    };
                    let from = (at - start) as usize;
                    let run = &part[from..(next - start) as usize];
                    let index = font.GetForeColor()? - SMILEY_COLOR;
                    // Text direkt daneben kann dieselbe Farbe haben, er bleibt Text.
                    for part in run.split_inclusive(|c| *c == OBJECT) {
                        let (text, has_smiley) = match part {
                            [text @ .., OBJECT] => (text, true),
                            text => (text, false),
                        };
                        line.push(&String::from_utf16_lossy(text), style);
                        if has_smiley && let Some((name, _)) = SMILIES.get(index as usize) {
                            line.push(&format!(":{name}:"), style);
                        }
                    }
                    at = next;
                }
                lines.push(line);
                start = end + 1;
            }
        }
        Ok(lines)
    }

    fn format(&self, action: Action) -> windows::core::Result<()> {
        unsafe {
            let selection = self.document.GetSelection()?;
            let font = selection.GetFont()?;
            let list = |kind: i32| {
                let para = selection.GetPara()?;
                let is_on = para.GetListType()? & 0xFFFF == kind & 0xFFFF;
                if !is_on && self.is_heading()? {
                    self.set_heading(false)?;
                }
                set_list(&para, if is_on { tomListNone.0 } else { kind })
            };
            match action {
                Action::Bold => font.SetBold(tomToggle.0),
                Action::Italic => font.SetItalic(tomToggle.0),
                Action::Strike => font.SetStrikeThrough(tomToggle.0),
                Action::Heading => {
                    let on = !self.is_heading()?;
                    if on {
                        set_list(&selection.GetPara()?, tomListNone.0)?;
                    }
                    self.set_heading(on)
                }
                Action::Bullets => list(tomListBullet.0),
                Action::Numbers => list(NUMBERS),
            }
        }
    }

    fn is_heading(&self) -> windows::core::Result<bool> {
        unsafe {
            let size = self.document.GetSelection()?.GetFont()?.GetSize()?;
            // Bei gemischter Auswahl kommt ein negativer Wert.
            Ok(size > SIZES[0] + 0.6)
        }
    }

    fn set_heading(&self, on: bool) -> windows::core::Result<()> {
        unsafe {
            let selection = self.document.GetSelection()?;
            let paragraphs = selection.GetDuplicate()?;
            paragraphs.Expand(tomParagraph.0)?;
            for font in [paragraphs.GetFont()?, selection.GetFont()?] {
                font.SetSize(SIZES[on as usize])?;
                font.SetBold(if on { ON } else { OFF })?;
            }
        }
        Ok(())
    }

    /// Neue Zeile. In einer leeren Listenzeile endet stattdessen die Liste.
    fn new_line(&self) -> windows::core::Result<()> {
        unsafe {
            let selection = self.document.GetSelection()?;
            let paragraph = selection.GetDuplicate()?;
            paragraph.Expand(tomParagraph.0)?;
            let is_empty = paragraph.GetText()?.iter().all(|c| *c == 13);
            let para = selection.GetPara()?;
            if is_empty && para.GetListType()? != tomListNone.0 {
                return set_list(&para, tomListNone.0);
            }
            let was_heading = self.is_heading()?;
            self.insert("\r");
            if was_heading {
                let next = self.document.GetSelection()?.GetDuplicate()?;
                next.Expand(tomParagraph.0)?;
                if next.GetText()?.iter().all(|c| *c == 13) {
                    self.set_heading(false)?;
                }
            }
        }
        Ok(())
    }

    fn current_format(&self) -> windows::core::Result<Format> {
        unsafe {
            let selection = self.document.GetSelection()?;
            let font = selection.GetFont()?;
            let list = selection.GetPara()?.GetListType()? & 0xFFFF;
            let heading = self.is_heading()?;
            Ok(Format {
                bold: font.GetBold()? == ON && !heading,
                italic: font.GetItalic()? == ON,
                strike: font.GetStrikeThrough()? == ON,
                heading,
                bullets: list == tomListBullet.0,
                numbers: list == tomListNumberAsArabic.0,
            })
        }
    }

    /// `true`, wenn die Taste hier erledigt ist.
    fn key_down(&self, key: VIRTUAL_KEY) -> bool {
        let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0 as i32) } < 0;
        // Mit AltGr meldet Windows auch Strg, etwa für @.
        let control = down(VK_CONTROL) && !down(VK_MENU);
        match key {
            VK_RETURN if down(VK_SHIFT) => {
                let _ = self.new_line();
            }
            VK_RETURN => later(App::submit_editor),
            VK_ESCAPE => later(|app| app.ui.invoke_cancel_edit()),
            VK_UP if self.is_empty() => later(|app| app.ui.invoke_edit_last_own()),
            VK_INSERT if down(VK_SHIFT) => later(App::paste),
            // Eine Einrückung kennt das Markdown des Chats nicht.
            VK_TAB => {}
            VK_V if control => later(App::paste),
            VK_B if control => format(Action::Bold),
            VK_I if control => format(Action::Italic),
            VK_C | VK_X | VK_A | VK_Z | VK_Y if control => return false,
            // Rich Edit kennt noch mehr Kürzel, etwa für Unterstreichen und Ausrichten.
            VIRTUAL_KEY(0x30..=0x5A) if control => {}
            _ => return false,
        }
        true
    }

    fn show_menu(&self, at: LPARAM) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let (mut start, mut end) = (0u32, 0u32);
            let (s, e) = (&raw mut start as usize, &raw mut end as isize);
            send(self.window, EM_GETSEL, s, e);
            let selected = if start == end { MF_GRAYED } else { MF_ENABLED };
            let _ = AppendMenuW(menu, selected, 1, w!("Cut"));
            let _ = AppendMenuW(menu, selected, 2, w!("Copy"));
            let _ = AppendMenuW(menu, MF_ENABLED, 3, w!("Paste"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_ENABLED, 4, w!("Select all"));
            let mut point = POINT {
                x: at.0 as i16 as i32,
                y: (at.0 >> 16) as i16 as i32,
            };
            // Mit der Menütaste geöffnet.
            if at.0 == -1 {
                let _ = GetCursorPos(&mut point);
            }
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let chosen = TrackPopupMenu(menu, flags, point.x, point.y, None, self.window, None);
            let _ = DestroyMenu(menu);
            match chosen.0 {
                1 => send(self.window, WM_CUT, 0, 0),
                2 => send(self.window, WM_COPY, 0, 0),
                3 => {
                    later(App::paste);
                    0
                }
                4 => send(self.window, EM_SETSEL, 0, -1),
                _ => 0,
            };
        }
    }

    fn paint_hint(&self) {
        let is_list = || self.current_format().is_ok_and(|f| f.bullets || f.numbers);
        if !self.is_empty() || is_list() {
            return;
        }
        let mut text: Vec<u16> = self.hint.borrow().to_vec();
        if text.is_empty() {
            return;
        }
        unsafe {
            let height = -(14.0 * self.scale.get()).round() as i32;
            let mut rect = RECT::default();
            let _ = GetClientRect(self.window, &mut rect);
            // Platz für den Textcursor.
            rect.left += 2;
            let context = GetDC(Some(self.window));
            let font = CreateFontW(
                height,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                Default::default(),
                Default::default(),
                Default::default(),
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(context, HGDIOBJ(font.0));
            SetBkMode(context, TRANSPARENT);
            SetTextColor(context, COLORREF(DIM));
            DrawTextW(context, &mut text, &mut rect, DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(context, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            ReleaseDC(Some(self.window), context);
        }
    }
}

const NUMBERS: i32 = tomListNumberAsArabic.0 | tomListPeriod.0;

fn set_list(para: &ITextPara, kind: i32) -> windows::core::Result<()> {
    unsafe {
        para.SetListType(kind)?;
        if kind == tomListNone.0 {
            return para.SetIndents(0.0, 0.0, 0.0);
        }
        para.SetListTab(INDENT)?;
        para.SetIndents(-INDENT, INDENT + 4.0, 0.0)
    }
}

fn send(window: HWND, message: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(window, message, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let done = match message {
        WM_KEYDOWN => with(|e| e.key_down(VIRTUAL_KEY(w.0 as u16))).unwrap_or(false),
        // Zu den Tasten, die oben schon erledigt sind. Rückschritt und Strg+Rückschritt nicht.
        WM_CHAR => matches!(w.0, 1..=7 | 9..=27),
        WM_PASTE => {
            later(App::paste);
            true
        }
        WM_CONTEXTMENU => {
            with(|e| e.show_menu(l));
            true
        }
        _ => false,
    };
    if done {
        return LRESULT(0);
    }
    if message == WM_CHAR && w.0 >= b' ' as usize {
        with(|e| {
            if w.0 == b' ' as usize {
                let _ = e.convert_word();
            }
            e.use_text_color();
        });
    }
    let result = unsafe { DefSubclassProc(window, message, w, l) };
    if message == WM_PAINT {
        with(Editor::paint_hint);
    }
    result
}

/// Rich Edit meldet Änderungen an sein übergeordnetes Fenster.
unsafe extern "system" fn on_parent_message(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_COMMAND if with(|e| e.window.0 as isize) == Some(l.0) => {
            let is_loading = with(|e| e.loading.get()) == Some(true);
            if (w.0 >> 16) as u32 == EN_CHANGE && !is_loading {
                // Der graue Text kommt oder geht.
                with(|e| unsafe { InvalidateRect(Some(e.window), None, false) });
            }
            return LRESULT(0);
        }
        WM_NOTIFY => {
            let header = unsafe { &*(l.0 as *const NMHDR) };
            if with(|e| e.window == header.hwndFrom) == Some(true) {
                match header.code {
                    EN_REQUESTRESIZE => {
                        let rect = unsafe { (*(l.0 as *const REQRESIZE)).rc };
                        let height = rect.bottom - rect.top;
                        let _ = slint::invoke_from_event_loop(move || {
                            with_app(move |app| app.editor_height(height))
                        });
                    }
                    EN_SELCHANGE => later(App::show_format),
                    _ => {}
                }
                return LRESULT(0);
            }
        }
        _ => {}
    }
    let result = unsafe { DefSubclassProc(window, message, w, l) };
    // Kommt das Fenster nach vorn, schreibt man gleich weiter.
    // Außer in ein Feld von Slint, das die Tastatur gerade hat.
    if message == WM_SETFOCUS {
        later(|_| {
            with(|e| {
                if !e.yielded.get() {
                    e.focus();
                }
            });
        });
    }
    // Ein Klick neben das Schreibfeld nimmt ihm die Tastatur nicht von selbst ab.
    if message == WM_LBUTTONDOWN {
        with(|e| {
            if e.yielded.get() && unsafe { GetFocus() } == e.window {
                let _ = unsafe { SetFocus(Some(e.parent)) };
            }
        });
    }
    result
}
