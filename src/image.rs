//! Reading a PNG into packed RGB, the way the model wants it.

use std::io::{BufRead, Seek};
use std::path::Path;

use png::{ColorType, Decoder, Transformations};

use crate::engine::Rgb;

/// Decode a PNG file. Alpha is dropped without blending, as Pillow's `convert("RGB")` does.
pub fn load_png(path: &Path) -> Result<Rgb, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    decode(std::io::BufReader::new(file)).map_err(|e| format!("cannot decode {} as a PNG: {e}", path.display()))
}

/// Write packed RGB as a PNG file.
pub fn save_png(path: &Path, image: &Rgb) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("cannot write {}: {e}", path.display());
    let file = std::fs::File::create(path).map_err(|e| fail(&e))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), image.width, image.height);
    encoder.set_color(ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| fail(&e))?;
    writer.write_image_data(&image.data).map_err(|e| fail(&e))?;
    writer.finish().map_err(|e| fail(&e))
}

fn decode(reader: impl BufRead + Seek) -> Result<Rgb, png::DecodingError> {
    let mut decoder = Decoder::new(reader);
    // Palettes and low bit depths become 8-bit gray or RGB; 16-bit samples are cut to 8.
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or(png::DecodingError::LimitsExceeded)?];
    let frame = reader.next_frame(&mut buffer)?;
    let pixels = &buffer[..frame.buffer_size()];
    let data = match frame.color_type {
        ColorType::Rgb => pixels.to_vec(),
        ColorType::Rgba => pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g]).collect(),
        ColorType::GrayscaleAlpha => pixels
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0]])
            .collect(),
        ColorType::Indexed => unreachable!("EXPAND turns palettes into RGB or RGBA"),
    };
    Ok(Rgb {
        width: frame.width,
        height: frame.height,
        data,
    })
}

/// Margin added on every side, as a share of the image's shorter side.
const MARGIN: f64 = 0.5;
/// The padded image is never more than this many times wider than high, or higher than wide.
const MAX_ASPECT: f64 = 2.0;

/// Centre a screen selection on a larger canvas before the model sees it. Returns the canvas
/// and where the selection sits on it.
///
/// Mirage reads text that fills the frame badly: a tight, wide selection of one or two lines
/// comes back as overlapping fragments ("Error: CO nnection refused (Os (OS error 111)").
/// With room around it the same selection reads cleanly. The margin and the aspect limit were
/// chosen on crops of `sample.png` only; see the README. The canvas takes the average colour
/// of the selection's outermost pixels, so no edge is added for the model to trip over.
pub fn pad_for_model(image: &Rgb) -> (Rgb, (u32, u32)) {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 {
        return (
            Rgb {
                width: image.width,
                height: image.height,
                data: image.data.clone(),
            },
            (0, 0),
        );
    }
    let pixel = |x: usize, y: usize| &image.data[(y * w + x) * 3..(y * w + x) * 3 + 3];
    let border = (0..w)
        .flat_map(|x| [(x, 0), (x, h - 1)])
        .chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
    let (mut sum, mut count) = ([0u64; 3], 0u64);
    for (x, y) in border {
        for (total, value) in sum.iter_mut().zip(pixel(x, y)) {
            *total += *value as u64;
        }
        count += 1;
    }
    let fill = sum.map(|total| (total / count) as u8);

    let margin = (MARGIN * w.min(h) as f64).round() as usize;
    let (mut canvas_w, mut canvas_h) = (w + 2 * margin, h + 2 * margin);
    canvas_h = canvas_h.max((canvas_w as f64 / MAX_ASPECT).ceil() as usize);
    canvas_w = canvas_w.max((canvas_h as f64 / MAX_ASPECT).ceil() as usize);
    let (left, top) = ((canvas_w - w) / 2, (canvas_h - h) / 2);

    let mut data = fill.repeat(canvas_w * canvas_h);
    for y in 0..h {
        let at = ((top + y) * canvas_w + left) * 3;
        data[at..at + w * 3].copy_from_slice(&image.data[y * w * 3..(y + 1) * w * 3]);
    }
    (
        Rgb {
            width: canvas_w as u32,
            height: canvas_h as u32,
            data,
        },
        (left as u32, top as u32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use png::{BitDepth, Encoder};
    use std::io::Cursor;

    fn encode(color: ColorType, depth: BitDepth, width: u32, height: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(depth);
        encoder.write_header().unwrap().write_image_data(data).unwrap();
        out
    }

    #[test]
    fn rgb_passes_through() {
        let png = encode(ColorType::Rgb, BitDepth::Eight, 2, 1, &[1, 2, 3, 4, 5, 6]);
        let rgb = decode(Cursor::new(png)).unwrap();
        assert_eq!((rgb.width, rgb.height), (2, 1));
        assert_eq!(rgb.data, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn alpha_is_dropped_not_blended() {
        let png = encode(
            ColorType::Rgba,
            BitDepth::Eight,
            2,
            1,
            &[10, 20, 30, 0, 40, 50, 60, 255],
        );
        assert_eq!(decode(Cursor::new(png)).unwrap().data, [10, 20, 30, 40, 50, 60]);
    }

    #[test]
    fn gray_is_replicated() {
        let png = encode(ColorType::Grayscale, BitDepth::Eight, 2, 1, &[7, 200]);
        assert_eq!(decode(Cursor::new(png)).unwrap().data, [7, 7, 7, 200, 200, 200]);
        let png = encode(ColorType::GrayscaleAlpha, BitDepth::Eight, 1, 1, &[9, 0]);
        assert_eq!(decode(Cursor::new(png)).unwrap().data, [9, 9, 9]);
    }

    #[test]
    fn sixteen_bit_keeps_the_high_byte() {
        let png = encode(
            ColorType::Rgb,
            BitDepth::Sixteen,
            1,
            1,
            &[0xAB, 0xCD, 0x12, 0x34, 0xFF, 0x00],
        );
        assert_eq!(decode(Cursor::new(png)).unwrap().data, [0xAB, 0x12, 0xFF]);
    }

    #[test]
    fn one_bit_gray_expands_to_full_range() {
        // Two pixels, bits 1 and 0, packed into one byte at the high end.
        let png = encode(ColorType::Grayscale, BitDepth::One, 2, 1, &[0b1000_0000]);
        assert_eq!(decode(Cursor::new(png)).unwrap().data, [255, 255, 255, 0, 0, 0]);
    }

    #[test]
    fn padding_centres_the_image_on_its_border_colour() {
        // 4 by 2, border pixels all (10, 20, 30): every pixel is on the border here.
        let image = Rgb {
            width: 4,
            height: 2,
            data: [10, 20, 30].repeat(8),
        };
        let (padded, (left, top)) = pad_for_model(&image);
        // Margin is half the shorter side: 1 pixel each side, so 6 by 4, within 2:1.
        assert_eq!((padded.width, padded.height), (6, 4));
        assert_eq!((left, top), (1, 1));
        assert_eq!(padded.data, [10, 20, 30].repeat(24));
    }

    #[test]
    fn padding_keeps_the_pixels_and_limits_the_aspect() {
        // One line of text is far wider than high: 40 by 2, with a recognisable middle.
        let mut data = [100u8, 100, 100].repeat(80);
        data[(40 + 7) * 3..(40 + 7) * 3 + 3].copy_from_slice(&[1, 2, 3]); // pixel (7, 1)
        let image = Rgb {
            width: 40,
            height: 2,
            data,
        };
        let (padded, (left, top)) = pad_for_model(&image);
        assert_eq!(
            (padded.width, padded.height),
            (42, 21),
            "42 wide needs 21 high to stay within 2:1"
        );
        assert_eq!((left, top), (1, 9));
        let at = ((top + 1) * padded.width + left + 7) as usize * 3;
        assert_eq!(padded.data[at..at + 3], [1, 2, 3]);
        // The same the other way round.
        let tall = Rgb {
            width: 2,
            height: 40,
            data: [5u8, 5, 5].repeat(80),
        };
        let (padded, _) = pad_for_model(&tall);
        assert_eq!((padded.width, padded.height), (21, 42));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(decode(Cursor::new(b"not a png".to_vec())).is_err());
    }
}
