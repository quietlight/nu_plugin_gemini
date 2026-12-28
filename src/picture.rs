//! Images on their way to the API: type detection from content, and the
//! rendering that makes a DOC AR4 bat recorder's bmp readable.

use std::io::Cursor;
use std::path::Path;

use base64::Engine;
use image::codecs::bmp::BmpDecoder;
use image::{GrayImage, ImageDecoder, ImageFormat, Luma, imageops};

/// An image ready to send.
pub struct Picture {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Picture {
    pub fn open(path: &Path, raw: bool) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_bytes(bytes, raw).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The type comes from the content, never the file name: the API rejects a
    /// mismatch, and a file that is not an image is not sent. A bat bmp is
    /// rendered to png unless `raw`.
    pub fn from_bytes(bytes: Vec<u8>, raw: bool) -> Result<Self, String> {
        let mime = sniff(&bytes).ok_or("not a png, jpeg, bmp, webp, gif, tiff or heic image")?;
        if mime == "image/bmp"
            && !raw
            && let Some(bat) = decode_bat(&bytes)?
        {
            return Ok(Self {
                mime: "image/png",
                bytes: png(&render_bat(&bat))?,
            });
        }
        Ok(Self { mime, bytes })
    }

    pub fn base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.bytes)
    }
}

fn sniff(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'B', b'M', ..] => "image/bmp",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "image/tiff",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "image/webp",
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] => match brand.get(..4)? {
            b"heic" | b"heix" | b"hevc" => "image/heic",
            b"mif1" | b"msf1" => "image/heif",
            _ => return None,
        },
        _ => return None,
    })
}

fn png(image: &GrayImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("cannot encode png: {e}"))?;
    Ok(out.into_inner())
}

// ── AR4 bat bmps ────────────────────────────────────────────────────────────
//
// A port of `04_render.py --square` from skraml exp48_bat_fill, the render
// Gemini was evaluated on. An AR4 bmp is 64 frequency bins by thousands of
// time steps, loud = bright. The render has time left to right, 88 kHz at the
// top, each bin's median removed, dark = loud, folded into stacked strips so
// the whole is near square, with kHz labels on the left.

/// Frequency bins in the file, and how many of them carry signal.
const FILE_BINS: u32 = 64;
const BINS: usize = 63;
/// Pixels per bin.
const SCALE: u32 = 4;
const MARGIN: u32 = 44;
const PAD: u32 = 4;
const GAP: u32 = 6;

/// The spectrogram in a bat bmp, loud = high; `None` for any other bmp. A bat
/// file is 8-bit with 64 bins on one side and longer on the other.
///
/// The values are the palette *indices*. AR4 files carry an inverted palette
/// (they display dark = loud), so the colours would be upside down.
fn decode_bat(bytes: &[u8]) -> Result<Option<GrayImage>, String> {
    let error = |e| format!("cannot decode bmp: {e}");
    let mut decoder = BmpDecoder::new(Cursor::new(bytes)).map_err(error)?;
    let (w, h) = decoder.dimensions();
    if w.min(h) != FILE_BINS || w.max(h) <= FILE_BINS || decoder.get_palette().is_none() {
        return Ok(None);
    }
    decoder.set_indexed_color(true);
    let mut values = vec![0; decoder.total_bytes() as usize];
    decoder.read_image(&mut values).map_err(error)?;
    Ok(GrayImage::from_raw(w, h, values))
}

fn render_bat(image: &GrayImage) -> GrayImage {
    let bins = normalise(load_bins(image));
    let steps = bins[0].len();
    let strip_h = BINS as u32 * SCALE + 2 * PAD;
    let strips = ((steps as f64 / strip_h as f64).sqrt().round_ties_even() as usize).max(1);
    let width = steps.div_ceil(strips);

    let mut out = GrayImage::from_pixel(
        width as u32 + MARGIN,
        strips as u32 * (strip_h + GAP),
        Luma([160]),
    );
    for s in 0..strips {
        let top = s as u32 * (strip_h + GAP);
        let mut strip = GrayImage::from_pixel(out.width(), strip_h, Luma([255]));
        for (bin, row) in bins.iter().enumerate() {
            for (x, v) in row.iter().skip(s * width).take(width).enumerate() {
                for dy in 0..SCALE {
                    let y = PAD + bin as u32 * SCALE + dy;
                    strip.put_pixel(MARGIN + x as u32, y, Luma([*v]));
                }
            }
        }
        for khz in [20, 40, 60, 80] {
            let y = PAD + (88 - khz) * FILE_BINS * SCALE / 88;
            for x in MARGIN - 6..MARGIN {
                strip.put_pixel(x, y, Luma([0]));
            }
            label(&mut strip, 2, y - 3, &format!("{khz}kHz"));
        }
        imageops::replace(&mut out, &strip, 0, top as i64);
    }
    out
}

/// `[bin][time]`, bin 0 at 88 kHz. Most files are stored on their side, 64
/// wide with time running up; some are already upright.
fn load_bins(image: &GrayImage) -> Vec<Vec<f64>> {
    let (w, h) = image.dimensions();
    let at = |x: u32, y: u32| image.get_pixel(x, y).0[0] as f64;
    (0..BINS as u32)
        .map(|bin| {
            // The first time step is not signal in either layout.
            if w == FILE_BINS {
                (0..h - 1).rev().map(|y| at(bin, y)).collect()
            } else {
                (1..w).map(|x| at(x, bin)).collect()
            }
        })
        .collect()
}

/// Background removed per bin, clipped at the 99.7th percentile, inverted.
fn normalise(mut bins: Vec<Vec<f64>>) -> Vec<Vec<u8>> {
    for row in &mut bins {
        let median = percentile(row.clone(), 50.0);
        row.iter_mut().for_each(|v| *v = (*v - median).max(0.0));
    }
    let top = match percentile(bins.concat(), 99.7) {
        0.0 => 1.0,
        p => p,
    };
    bins.iter()
        .map(|row| {
            row.iter()
                .map(|v| (255.0 - (v / top).min(1.0) * 255.0) as u8)
                .collect()
        })
        .collect()
}

/// Linear interpolation between ranks, as numpy does it.
fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let rank = p / 100.0 * (values.len() - 1) as f64;
    let (lo, hi) = (values[rank.floor() as usize], values[rank.ceil() as usize]);
    lo + (hi - lo) * rank.fract()
}

/// Draw text in a 5x7 font that has only the characters the labels use.
fn label(image: &mut GrayImage, x: u32, y: u32, text: &str) {
    for (i, c) in text.chars().enumerate() {
        let rows: [u8; 7] = match c {
            '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
            '2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
            '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
            '6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
            '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
            'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
            'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
            'z' => [0x00, 0x00, 0x1f, 0x02, 0x04, 0x08, 0x1f],
            _ => unreachable!("no glyph for {c:?}"),
        };
        for (dy, row) in rows.iter().enumerate() {
            for dx in 0..5 {
                if row & (0x10 >> dx) != 0 {
                    image.put_pixel(x + i as u32 * 6 + dx, y + dy as u32, Luma([0]));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bmp(image: &GrayImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, ImageFormat::Bmp).unwrap();
        out.into_inner()
    }

    #[test]
    fn only_images_are_accepted() {
        assert!(Picture::from_bytes(b"api_key = secret".to_vec(), false).is_err());
        assert!(Picture::from_bytes(Vec::new(), false).is_err());
        let jpeg = Picture::from_bytes(b"\xff\xd8\xff\xe0".to_vec(), false).unwrap();
        assert_eq!(jpeg.mime, "image/jpeg");
    }

    #[test]
    fn a_bat_bmp_is_rendered_and_others_are_left_alone() {
        let bat = bmp(&GrayImage::new(64, 1000));
        let sent = Picture::from_bytes(bat.clone(), false).unwrap();
        assert_eq!(sent.mime, "image/png");
        assert_eq!(Picture::from_bytes(bat, true).unwrap().mime, "image/bmp");
        let photo = bmp(&GrayImage::new(640, 480));
        assert_eq!(Picture::from_bytes(photo, false).unwrap().mime, "image/bmp");
    }

    #[test]
    fn an_inverted_palette_does_not_invert_the_render() {
        let mut call = GrayImage::new(64, 1000);
        call.put_pixel(10, 500, Luma([200]));
        let plain = bmp(&call);
        let mut inverted = plain.clone();
        let pixels = u32::from_le_bytes(plain[10..14].try_into().unwrap()) as usize;
        for (i, entry) in inverted[pixels - 1024..pixels].chunks_mut(4).enumerate() {
            entry[..3].fill(255 - i as u8);
        }
        assert_ne!(plain, inverted);
        assert_eq!(decode_bat(&inverted).unwrap().unwrap(), call);
        assert_eq!(decode_bat(&plain).unwrap().unwrap(), call);
    }

    #[test]
    fn both_layouts_render_the_same() {
        // One loud call at time 300, bin 10, in 1000 steps.
        let mut upright = GrayImage::new(1000, 64);
        let mut sideways = GrayImage::new(64, 1000);
        for t in 300..310 {
            upright.put_pixel(t, 10, Luma([200]));
            sideways.put_pixel(10, 999 - t, Luma([200]));
        }
        let render = render_bat(&upright);
        assert_eq!(render, render_bat(&sideways));
        // 999 steps fold into 2 strips of 500; the call lands in the first.
        assert_eq!(render.dimensions(), (544, 2 * 266));
        assert_eq!(render.get_pixel(44 + 299, 4 + 10 * 4), &Luma([0]));
        assert_eq!(render.get_pixel(44 + 298, 4 + 10 * 4), &Luma([255]));
    }
}
