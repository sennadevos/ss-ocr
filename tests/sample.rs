//! Runs the built binary, real model included, on `sample.png`.

mod common;

use std::process::Command;

use common::{BINARY, ROOT, check_sample, distance};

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
    let out = Command::new(BINARY)
        .args(["--file", &format!("{ROOT}/sample.png"), "--no-clipboard", "--no-notify"])
        .output()
        .expect("the binary runs");
    assert!(
        out.status.success(),
        "exit {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    check_sample(&String::from_utf8_lossy(&out.stdout)).unwrap();
}
