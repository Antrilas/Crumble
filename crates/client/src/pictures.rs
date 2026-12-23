//! Bilder für die Anzeige lesen, verkleinern und bewegte abspielen.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{
    AnimationDecoder, DynamicImage, Frames, ImageDecoder, ImageFormat, ImageReader, Limits,
};
use protocol::MAX_ANIMATED_PIXELS;
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// Breite und Höhe, in die das Bild passen soll. Vergrößert wird nie.
pub type Room = (u32, u32);

const MAX_MEMORY: u64 = 400 << 20;
/// Kürzere Pausen zwischen zwei Bildern gelten wie im Browser als Versehen.
const SHORTEST: Duration = Duration::from_millis(20);
const USUAL: Duration = Duration::from_millis(100);

fn pixels(image: DynamicImage, room: Room) -> Pixels {
    let image = match image.width() > room.0 || image.height() > room.1 {
        true => image.thumbnail(room.0.max(1), room.1.max(1)),
        false => image,
    };
    let image = image.into_rgba8();
    Pixels::clone_from_slice(image.as_raw(), image.width(), image.height())
}

pub fn decode(data: &[u8], room: Room) -> Option<Pixels> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(pixels(image, room))
}

/// Auf die Maße vom Server ist kein Verlass.
fn is_playable(decoder: &impl ImageDecoder) -> bool {
    let (width, height) = decoder.dimensions();
    width as u64 * height as u64 <= MAX_ANIMATED_PIXELS
}

fn frames(data: &[u8]) -> Option<Frames<'_>> {
    let data = Cursor::new(data);
    match image::guess_format(data.get_ref()).ok()? {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(data).ok()?;
            let mut limits = Limits::default();
            limits.max_alloc = Some(MAX_MEMORY);
            decoder.set_limits(limits).ok()?;
            is_playable(&decoder).then(|| decoder.into_frames())
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(data).ok()?;
            is_playable(&decoder).then(|| decoder.into_frames())
        }
        _ => None,
    }
}

/// Ob es mehr als ein Einzelbild gibt.
pub fn is_animated(data: &[u8]) -> bool {
    let frames = frames(data).into_iter().flatten().take(2);
    frames.filter(Result::is_ok).count() == 2
}

/// Wie lange ein bewegtes Bild noch läuft. Wer es anzeigt, verlängert laufend. So hört es von
/// selbst auf, sobald es niemand mehr sieht.
#[derive(Clone, Default)]
pub struct Life(Arc<AtomicU64>);

impl Life {
    const LEFT: Duration = Duration::from_millis(900);

    pub fn extend(&self) {
        let left = Self::LEFT.as_millis() as u64;
        self.0.store(left, Ordering::Relaxed);
    }

    /// Bis zum Ende von [`Self::stop`].
    pub fn extend_forever(&self) {
        self.0.store(u64::MAX / 2, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.0.store(0, Ordering::Relaxed);
    }

    pub fn is_over(&self) -> bool {
        self.0.load(Ordering::Relaxed) == 0
    }

    fn spend(&self, time: Duration) {
        let time = time.as_millis() as u64;
        let less = |left: u64| Some(left.saturating_sub(time));
        let _ = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, less);
    }
}

/// Spielt ein bewegtes Bild in einem eigenen Thread, bis `life` endet. Es liegt immer nur ein
/// Einzelbild im Speicher.
pub fn play(data: Arc<[u8]>, room: Room, life: Life, show: impl Fn(Pixels) + Send + 'static) {
    let run = move || {
        while !life.is_over() {
            let mut count = 0;
            for frame in frames(&data).into_iter().flatten() {
                let Ok(frame) = frame else { break };
                if life.is_over() {
                    return;
                }
                count += 1;
                let delay = Duration::from(frame.delay());
                show(pixels(frame.into_buffer().into(), room));
                let delay = if delay < SHORTEST { USUAL } else { delay };
                // Lange Pausen in Stücken, damit das Ende nicht zu spät kommt.
                let mut left = delay;
                while !left.is_zero() && !life.is_over() {
                    let step = left.min(Duration::from_millis(200));
                    std::thread::sleep(step);
                    life.spend(step);
                    left -= step;
                }
            }
            // Es bewegt sich gar nichts. Warten, sonst begänne gleich der nächste Versuch.
            while count < 2 && !life.is_over() {
                std::thread::sleep(SHORTEST * 10);
                life.spend(SHORTEST * 10);
            }
        }
    };
    let _ = std::thread::Builder::new().name("bild".into()).spawn(run);
}
