//! Runs the built binary, real model included, on `sample.png`.
//!
//! `tests/golden/sample.txt` holds what the image really says. The model is allowed a few
//! wrong characters per line: its output differs slightly between CPUs (a `.` for a `:`, a
//! dropped bracket), so an exact comparison would pass on one machine and fail on the next.

use std::process::Command;

/// Wrong characters allowed in a line of `len` characters: one in ten, and at least two.
fn allowed(len: usize) -> usize {
    (len / 10).max(2)
}

/// Levenshtein distance, counted in characters.
fn distance(a: &str, b: &str) -> usize {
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

#[test]
fn distance_counts_edits() {
    assert_eq!(distance("", ""), 0);
    assert_eq!(distance("abc", "abc"), 0);
    assert_eq!(distance("client.rs.42", "client.rs:42"), 1);
    assert_eq!(distance("error 111", "error 111)"), 1);
    assert_eq!(distance("kitten", "sitting"), 3);
    assert_eq!(distance("", "abc"), 3);
}

#[test]
fn reads_the_sample() {
    let root = env!("CARGO_MANIFEST_DIR");
    let out = Command::new(env!("CARGO_BIN_EXE_shot2text"))
        .args(["--file", &format!("{root}/sample.png"), "--no-clipboard", "--no-notify"])
        .output()
        .expect("the binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "exit {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    let text = stdout
        .strip_prefix("--- text\n")
        .and_then(|rest| rest.split_once("\n--- description\n"))
        .map(|(text, _)| text)
        .unwrap_or_else(|| panic!("unexpected output shape:\n{stdout}"));
    let golden = std::fs::read_to_string(format!("{root}/tests/golden/sample.txt")).expect("golden file");

    let (got, want): (Vec<&str>, Vec<&str>) = (text.lines().collect(), golden.lines().collect());
    assert_eq!(
        got.len(),
        want.len(),
        "line count differs.\ngot:\n{text}\nwant:\n{golden}"
    );
    for (got, want) in got.iter().zip(&want) {
        let (wrong, limit) = (distance(got, want), allowed(want.chars().count()));
        assert!(
            wrong <= limit,
            "{wrong} wrong characters, {limit} allowed.\ngot:  {got}\nwant: {want}"
        );
    }
}
