//! Bilder: Angaben zur Kamera und zum Ort entfernen, prüfen und verkleinern.
//!
//! Entfernt wird ohne neues Komprimieren, das Bild selbst bleibt also unverändert.

use std::io::Cursor;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use protocol::{MAX_ANIMATED_PIXELS, Picture};

/// Größte Vorschau. Der Chat zeigt Bilder halb so groß, das reicht also auch für scharfe
/// Bildschirme.
const PREVIEW: (u32, u32) = (800, 600);
/// Kleine Bilder bis zu dieser Größe sind ihre eigene Vorschau.
const SMALL: usize = 200_000;
/// Der Server hat wenig Speicher. Größere Bilder gelten als gewöhnliche Dateien.
const MAX_PIXELS: u64 = 64_000_000;
const MAX_MEMORY: u64 = 400 << 20;

#[derive(Default)]
pub struct Checked {
    /// Ersetzt den Inhalt der Datei.
    pub cleaned: Option<Vec<u8>>,
    /// `None`, wenn die App es nicht als Bild anzeigen kann.
    pub picture: Option<Picture>,
    pub preview: Option<Vec<u8>>,
}

/// Der Inhalt entscheidet, nicht die Endung.
pub fn check(data: &[u8]) -> Checked {
    let Ok(format) = image::guess_format(data) else {
        return Checked::default();
    };
    let orientation = orientation(data, format);
    let cleaned = match format {
        ImageFormat::Jpeg => clean_jpeg(data, orientation),
        ImageFormat::Png => clean_png(data),
        ImageFormat::WebP => clean_webp(data),
        ImageFormat::Gif => clean_gif(data),
        _ => None,
    };
    let Some(cleaned) = cleaned else {
        return Checked::default();
    };
    let (picture, preview) = match inspect(&cleaned, format) {
        Some((picture, preview)) => (Some(picture), preview),
        None => (None, None),
    };
    Checked {
        cleaned: Some(cleaned),
        picture,
        preview,
    }
}

fn reader(data: &[u8], format: ImageFormat) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    reader
}

fn orientation(data: &[u8], format: ImageFormat) -> Orientation {
    let decoder = reader(data, format).into_decoder();
    let found = decoder.and_then(|mut d| d.orientation());
    found.unwrap_or(Orientation::NoTransforms)
}

fn has_two_frames(gif: &[u8]) -> Option<bool> {
    let mut decoder = GifDecoder::new(Cursor::new(gif)).ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_MEMORY);
    decoder.set_limits(limits).ok()?;
    let frames = decoder.into_frames().take(2);
    Some(frames.filter(Result::is_ok).count() == 2)
}

fn inspect(data: &[u8], format: ImageFormat) -> Option<(Picture, Option<Vec<u8>>)> {
    let mut decoder = reader(data, format).into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    let pixels = width as u64 * height as u64;
    // Bewegte Bilder brauchen mehrere Flächen zugleich, und jede App packt sie laufend aus.
    let animated = match format {
        ImageFormat::Gif if pixels <= MAX_ANIMATED_PIXELS => has_two_frames(data)?,
        ImageFormat::Gif => true,
        ImageFormat::WebP => WebPDecoder::new(Cursor::new(data)).ok()?.has_animation(),
        _ => false,
    };
    let most = if animated {
        MAX_ANIMATED_PIXELS
    } else {
        MAX_PIXELS
    };
    if pixels > most {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let (width, height) = (image.width(), image.height());
    let picture = Picture {
        width,
        height,
        animated,
    };
    let fits = width <= PREVIEW.0 && height <= PREVIEW.1;
    if fits && data.len() <= SMALL {
        return Some((picture, None));
    }
    if !fits {
        image = image.thumbnail(PREVIEW.0, PREVIEW.1);
    }
    let image = image.into_rgba8();
    let mut preview = Cursor::new(Vec::new());
    if image.pixels().all(|p| p.0[3] == 255) {
        let image = DynamicImage::ImageRgba8(image).into_rgb8();
        image
            .write_with_encoder(JpegEncoder::new_with_quality(&mut preview, 85))
            .ok()?;
    } else {
        image.write_to(&mut preview, ImageFormat::Png).ok()?;
    }
    Some((picture, Some(preview.into_inner())))
}

/// Behält nur, was zum Zeichnen nötig ist. Alles hinter dem Bildende fällt weg, manche Handys
/// hängen dort Videos an.
fn clean_jpeg(data: &[u8], orientation: Orientation) -> Option<Vec<u8>> {
    let mut out = data.get(..2)?.to_vec();
    let turn = orientation.to_exif();
    if turn != 1 {
        // Ein Exif-Block, in dem allein die Drehung steht.
        out.extend_from_slice(
            b"\xFF\xE1\0\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01",
        );
        out.extend_from_slice(&[0, turn, 0, 0, 0, 0, 0, 0]);
    }
    let mut at = 2;
    loop {
        // Vor einer Marke dürfen Füllbytes stehen.
        while data.get(at..at + 2)? == [0xFF, 0xFF] {
            at += 1;
        }
        let [0xFF, marker] = *data.get(at..at + 2)? else {
            return None;
        };
        if marker == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            return Some(out);
        }
        let length = u16::from_be_bytes(*data.get(at + 2..)?.first_chunk()?) as usize;
        let segment = data.get(at..at + 2 + length)?;
        at += segment.len();
        let content = segment.get(4..)?;
        let keep = match marker {
            0xE0 | 0xEE => true,
            0xE2 => content.starts_with(b"ICC_PROFILE\0"),
            0xE1..=0xEF | 0xFE => false,
            _ => true,
        };
        if keep {
            out.extend_from_slice(segment);
        }
        // Dahinter folgen Bilddaten bis zur nächsten echten Marke.
        if marker == 0xDA {
            let start = at;
            while !matches!(data.get(at..at + 2)?, [0xFF, m] if !matches!(m, 0 | 0xD0..=0xD7 | 0xFF))
            {
                at += 1;
            }
            out.extend_from_slice(&data[start..at]);
        }
    }
}

fn clean_png(data: &[u8]) -> Option<Vec<u8>> {
    const KEEP: [&[u8; 4]; 13] = [
        b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT",
        b"acTL", b"fcTL", b"fdAT",
    ];
    let mut out = data.get(..8)?.to_vec();
    let mut at = 8;
    loop {
        let header: &[u8; 8] = data.get(at..)?.first_chunk()?;
        let length = u32::from_be_bytes(*header.first_chunk()?) as usize;
        let chunk = data.get(at..at.checked_add(length)?.checked_add(12)?)?;
        at += chunk.len();
        let name: &[u8; 4] = header.last_chunk()?;
        if KEEP.contains(&name) {
            out.extend_from_slice(chunk);
        }
        if name == b"IEND" {
            return Some(out);
        }
    }
}

fn clean_webp(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = data.get(..12)?.to_vec();
    let end = u32::from_le_bytes(*data[4..].first_chunk()?) as usize + 8;
    let data = data.get(..end)?;
    let mut at = 12;
    while at < end {
        let length = u32::from_le_bytes(*data.get(at + 4..)?.first_chunk()?) as usize;
        let chunk = data.get(at..at.checked_add(length)?.checked_add(8 + length % 2)?)?;
        at += chunk.len();
        match &chunk[..4] {
            b"EXIF" | b"XMP " => {}
            b"VP8X" => {
                let start = out.len();
                out.extend_from_slice(chunk);
                // Beides ist nicht mehr da.
                *out.get_mut(start + 8)? &= !0x0C;
            }
            _ => out.extend_from_slice(chunk),
        }
    }
    let size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

fn clean_gif(data: &[u8]) -> Option<Vec<u8>> {
    // Länge der Farbtabelle.
    let table = |flags: u8| {
        if flags & 0x80 > 0 {
            6 << (flags & 7)
        } else {
            0
        }
    };
    // Blöcke bis zum leeren Block am Ende.
    let blocks = |mut at: usize| loop {
        let length = *data.get(at)? as usize;
        at += length + 1;
        if length == 0 {
            return Some(at);
        }
    };
    let mut at = 13 + table(*data.get(10)?);
    let mut out = data.get(..at)?.to_vec();
    loop {
        let start = at;
        let keep = match data.get(at)? {
            0x3B => {
                out.push(0x3B);
                return Some(out);
            }
            0x2C => {
                at = blocks(at + 11 + table(*data.get(at + 9)?))?;
                true
            }
            0x21 => {
                let label = *data.get(at + 1)?;
                at = blocks(at + 2)?;
                // Von den Anwendungen zählt nur, wie oft sich alles wiederholt.
                label == 0xF9 || label == 0xFF && data[start + 3..].starts_with(b"NETSCAPE2.0")
            }
            _ => return None,
        };
        if keep {
            out.extend_from_slice(data.get(start..at)?);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Frame, RgbaImage};

    const SECRET: &[u8] = b"GPS 52.5 13.4";

    fn encode(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn contains(data: &[u8]) -> bool {
        data.windows(SECRET.len()).any(|w| w == SECRET)
    }

    fn insert(data: &[u8], at: usize, extra: &[&[u8]]) -> Vec<u8> {
        [&data[..at], &extra.concat(), &data[at..]].concat()
    }

    /// Ein Verlauf, damit nicht jedes Pixel gleich ist.
    fn image(width: u32, height: u32) -> DynamicImage {
        let pixel = |x, y| image::Rgb([x as u8, y as u8, (x * y) as u8]);
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, pixel))
    }

    #[test]
    fn jpeg_loses_location_but_keeps_rotation() {
        let jpeg = encode(&image(1000, 400), ImageFormat::Jpeg);
        // Exif mit Drehung um 90 Grad (6) und dem Ort dahinter.
        let tiff = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let length = (2 + tiff.len() + SECRET.len()) as u16;
        let mut photo = insert(
            &jpeg,
            2,
            &[b"\xFF\xE1", &length.to_be_bytes(), tiff, SECRET],
        );
        photo.extend_from_slice(SECRET);
        let checked = check(&photo);
        let picture = checked.picture.unwrap();
        assert_eq!((picture.width, picture.height), (400, 1000));
        let cleaned = checked.cleaned.unwrap();
        assert!(contains(&photo) && !contains(&cleaned));
        // Ein zweites Mal ändert nichts mehr.
        assert_eq!(check(&cleaned).cleaned.unwrap(), cleaned);
        let preview = image::load_from_memory(&checked.preview.unwrap()).unwrap();
        assert_eq!((preview.width(), preview.height()), (240, 600));
    }

    #[test]
    fn png_and_webp_lose_texts() {
        let png = encode(&image(30, 20), ImageFormat::Png);
        let length = (SECRET.len() as u32).to_be_bytes();
        let noted = insert(&png, 33, &[&length, b"tEXt", SECRET, &[0; 4]]);
        let checked = check(&noted);
        assert_eq!(checked.cleaned.unwrap(), png);
        assert!(checked.preview.is_none() && !checked.picture.unwrap().animated);

        let webp = encode(&image(30, 20), ImageFormat::WebP);
        let length = (SECRET.len() as u32).to_le_bytes();
        let mut noted = insert(&webp, webp.len(), &[b"EXIF", &length, SECRET, &[0]]);
        let size = (noted.len() as u32 - 8).to_le_bytes();
        noted[4..8].copy_from_slice(&size);
        let checked = check(&noted);
        assert_eq!(checked.cleaned.unwrap(), webp);
        assert_eq!(checked.picture.unwrap().width, 30);
    }

    #[test]
    fn gif_keeps_its_frames() {
        let mut gif = Vec::new();
        let mut encoder = GifEncoder::new(&mut gif);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        for shade in [0, 128, 255] {
            let pixel = image::Rgba([shade, 0, 0, 255]);
            let frame = Frame::new(RgbaImage::from_pixel(20, 10, pixel));
            encoder.encode_frame(frame).unwrap();
        }
        drop(encoder);
        let end = gif.len() - 1;
        let noted = insert(
            &gif,
            end,
            &[b"\x21\xFE", &[SECRET.len() as u8], SECRET, &[0]],
        );
        let checked = check(&noted);
        assert_eq!(checked.cleaned.unwrap(), gif);
        assert!(checked.picture.unwrap().animated);
    }

    #[test]
    fn huge_gifs_are_plain_files() {
        let mut gif = Vec::new();
        let mut encoder = GifEncoder::new(&mut gif);
        for _ in 0..2 {
            let frame = RgbaImage::from_pixel(2100, 2000, image::Rgba([9, 9, 9, 255]));
            encoder.encode_frame(Frame::new(frame)).unwrap();
        }
        drop(encoder);
        let checked = check(&gif);
        assert!(checked.cleaned.is_some() && checked.picture.is_none());
    }

    #[test]
    fn everything_else_is_a_plain_file() {
        let png = encode(&image(30, 20), ImageFormat::Png);
        for data in [
            &b"hello"[..],
            b"",
            b"GIF89a",
            b"\xFF\xD8\xFF\xE0",
            &png[..60],
        ] {
            let checked = check(data);
            assert!(checked.picture.is_none() && checked.cleaned.is_none());
        }
    }
}
