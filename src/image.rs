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
    fn garbage_is_an_error() {
        assert!(decode(Cursor::new(b"not a png".to_vec())).is_err());
    }
}
