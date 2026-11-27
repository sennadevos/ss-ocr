//! Shared by the tests that run the real binary on the sample image.
//!
//! `tests/golden/sample.txt` holds what the image really says. The model is allowed a few
//! wrong characters per line: its output differs slightly between CPUs (a `.` for a `:`, a
//! dropped bracket), so an exact comparison would pass on one machine and fail on the next.

#![allow(dead_code)]

pub const ROOT: &str = env!("CARGO_MANIFEST_DIR");
pub const BINARY: &str = env!("CARGO_BIN_EXE_ss-ocr");

/// Wrong characters allowed in a line of `len` characters: one in ten, and at least two.
pub fn allowed(len: usize) -> usize {
    (len / 10).max(2)
}

/// Levenshtein distance, counted in characters.
pub fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitute = diagonal + usize::from(ca != *cb);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// The text part of the binary's standard output.
pub fn text_of(stdout: &str) -> Result<&str, String> {
    stdout
        .strip_prefix("--- text\n")
        .and_then(|rest| rest.split_once("\n--- description\n"))
        .map(|(text, _)| text)
        .ok_or_else(|| format!("unexpected output shape:\n{stdout}"))
}

/// Whether `stdout` is a reading of the sample image, and if not, why.
pub fn check_sample(stdout: &str) -> Result<(), String> {
    check_sample_lines(stdout, 0..usize::MAX)
}

/// The same for a selection that holds only some lines of the sample, counted from 0.
pub fn check_sample_lines(stdout: &str, lines: std::ops::Range<usize>) -> Result<(), String> {
    let text = text_of(stdout)?;
    let golden = std::fs::read_to_string(format!("{ROOT}/tests/golden/sample.txt")).expect("golden file");
    let golden: Vec<&str> = golden.lines().skip(lines.start).take(lines.end - lines.start).collect();
    let golden = golden.join("\n");
    let (got, want): (Vec<&str>, Vec<&str>) = (text.lines().collect(), golden.lines().collect());
    if got.len() != want.len() {
        return Err(format!("line count differs.\ngot:\n{text}\nwant:\n{golden}"));
    }
    for (got, want) in got.iter().zip(&want) {
        let (wrong, limit) = (distance(got, want), allowed(want.chars().count()));
        if wrong > limit {
            return Err(format!(
                "{wrong} wrong characters, {limit} allowed.\ngot:  {got}\nwant: {want}"
            ));
        }
    }
    Ok(())
}

/// A PNG file as width, height and packed RGB.
pub fn load_rgb(path: &std::path::Path) -> (u32, u32, Vec<u8>) {
    let file = std::io::BufReader::new(std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())));
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().unwrap();
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut buffer).unwrap();
    let pixels = &buffer[..frame.buffer_size()];
    let rgb = match frame.color_type {
        png::ColorType::Rgb => pixels.to_vec(),
        png::ColorType::Rgba => pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        other => panic!("unexpected colour type {other:?}"),
    };
    (frame.width, frame.height, rgb)
}
