//! Select a region, read it with a local vision model, put the text on the clipboard.
//!
//! One self-contained binary: the Cactus engine and the Mirage weights are linked in.
//! Bind it to a key in your compositor.

mod engine;
mod geometry;
mod image;
mod record;
mod select;
mod wayland;
mod wlclip;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use geometry::Rect;
use record::Record;
use serde::Serialize;
use serde_json::Value;

const USAGE: &str = "\
Select a region of the screen, read it with a local vision model, put the text on the clipboard.

Usage: ss-ocr [options]

With no options the screen freezes; drag a rectangle with mouse or finger.
Esc or right click cancels.

Options:
  --file PATH         read this PNG instead of the screen
  --output NAME       read an output without asking, e.g. eDP-1
  --region X,Y,WxH    with --output: only this part, in pixels of that output
  --outputs           list the outputs and how the compositor captures them
  --save PATH         also write the image that goes to the model as a PNG
  --no-clipboard      do not touch the clipboard
  --no-notify         do not send a notification
  --json              print the model's raw record
  -h, --help          show this help

Environment:
  SS_OCR_WEIGHTS      path to a Mirage .cact file to use instead of the built-in one
  SS_OCR_TRACE        set to log what the capture and the overlay do, on stderr
";

// Tried only when the compositor has no data-control protocol (GNOME) or the session is X11.
const CLIPBOARD_FALLBACKS: [&[&str]; 3] = [
    &["wl-copy"],
    &["xclip", "-selection", "clipboard"],
    &["xsel", "--clipboard", "--input"],
];

#[derive(Default)]
struct Args {
    file: Option<PathBuf>,
    output: Option<String>,
    region: Option<Rect>,
    outputs: bool,
    save: Option<PathBuf>,
    no_clipboard: bool,
    no_notify: bool,
    json: bool,
}

enum Parsed {
    Run(Args),
    Help,
    Bad(String),
}

/// `X,Y,WxH`, all whole numbers, with a size of at least one pixel.
fn parse_region(text: &str) -> Option<Rect> {
    let mut parts = text.splitn(3, ',');
    let (x, y, size) = (parts.next()?, parts.next()?, parts.next()?);
    let (w, h) = size.split_once('x')?;
    let number = |s: &str| s.trim().parse::<i32>().ok();
    let rect = Rect::new(number(x)?, number(y)?, number(w)?, number(h)?);
    (rect.x >= 0 && rect.y >= 0 && rect.w > 0 && rect.h > 0).then_some(rect)
}

fn parse_args(mut argv: impl Iterator<Item = String>) -> Parsed {
    let mut args = Args::default();
    while let Some(arg) = argv.next() {
        // Options that take a value accept both `--name value` and `--name=value`.
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name.to_owned(), Some(value.to_owned())),
            _ => (arg.clone(), None),
        };
        let value = |argv: &mut dyn Iterator<Item = String>| inline.clone().or_else(|| argv.next());
        match name.as_str() {
            "-h" | "--help" => return Parsed::Help,
            "--no-clipboard" => args.no_clipboard = true,
            "--no-notify" => args.no_notify = true,
            "--json" => args.json = true,
            "--outputs" => args.outputs = true,
            "--file" | "--output" | "--region" | "--save" => {
                let Some(value) = value(&mut argv) else {
                    return Parsed::Bad(format!("{name} needs a value"));
                };
                match name.as_str() {
                    "--file" => args.file = Some(value.into()),
                    "--output" => args.output = Some(value),
                    "--save" => args.save = Some(value.into()),
                    _ => match parse_region(&value) {
                        Some(region) => args.region = Some(region),
                        None => {
                            return Parsed::Bad(format!(
                                "--region wants X,Y,WxH, for example 0,0,640x480; got {value}"
                            ));
                        }
                    },
                }
            }
            _ => return Parsed::Bad(format!("unrecognised argument: {arg}")),
        }
    }
    if args.region.is_some() && args.output.is_none() {
        return Parsed::Bad("--region needs --output".into());
    }
    if args.file.is_some() && args.output.is_some() {
        return Parsed::Bad("--file and --output exclude each other".into());
    }
    Parsed::Run(args)
}

/// Whether `name` is an executable file in some directory on `PATH`.
fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    match wlclip::copy(text) {
        Ok(()) => return true,
        Err(e) => eprintln!("native clipboard unavailable: {e}"),
    }
    for cmd in CLIPBOARD_FALLBACKS {
        if !on_path(cmd[0]) {
            continue;
        }
        let Ok(mut child) = Command::new(cmd[0]).args(&cmd[1..]).stdin(Stdio::piped()).spawn() else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if child.wait().is_ok_and(|s| s.success()) {
            return true;
        }
    }
    false
}

/// The Mirage weights this binary was built with.
static WEIGHTS: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/mirage.cact"));

/// Run the model on an image and return its raw JSON record.
fn infer(rgb: &engine::Rgb) -> Result<Value, String> {
    let weights: Cow<[u8]> = match std::env::var_os("SS_OCR_WEIGHTS").filter(|p| !p.is_empty()) {
        Some(custom) => std::fs::read(&custom)
            .map(Cow::Owned)
            .map_err(|e| format!("cannot read {}: {e}", Path::new(&custom).display()))?,
        None => Cow::Borrowed(WEIGHTS),
    };
    let mut mirage = engine::Mirage::load(&weights).map_err(|e| e.to_string())?;
    mirage.describe(rgb).map_err(|e| e.to_string())
}

/// The last `n` characters of `s`.
fn tail(s: &str, n: usize) -> &str {
    s.char_indices()
        .rev()
        .nth(n.saturating_sub(1))
        .map_or(s, |(i, _)| &s[i..])
}

/// The first `n` characters of `s`.
fn head(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

fn pretty(value: &Value) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    value
        .serialize(&mut serializer)
        .expect("a JSON value always serializes");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// `--outputs`: what the compositor reports, and how each capture came back.
fn list_outputs() -> ExitCode {
    let reports = match wayland::outputs() {
        Ok(reports) => reports,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    for r in reports {
        let (mode, transform) = (format!("{}x{}", r.mode.0, r.mode.1), format!("{:?}", r.transform));
        match r.frame {
            Some(f) => println!(
                "{}: mode {mode}, transform {transform}; frame {}x{} {}{}, upright {}x{}, captured in {} ms",
                r.name,
                f.size.0,
                f.size.1,
                f.format,
                if f.y_invert { " bottom-up" } else { "" },
                f.upright.0,
                f.upright.1,
                f.millis
            ),
            None => println!("{}: mode {mode}, transform {transform}; capture failed", r.name),
        }
    }
    ExitCode::SUCCESS
}

fn run(args: Args) -> ExitCode {
    if args.outputs {
        return list_outputs();
    }
    let notify = |title: &str, body: &str| {
        if !args.no_notify && on_path("notify-send") {
            let _ = Command::new("notify-send").args(["-a", "ss-ocr", title, body]).status();
        }
    };

    let fail = |message: &str| {
        notify("ss-ocr failed", tail(message, 300));
        eprintln!("{message}");
        ExitCode::from(2)
    };

    let image = match (&args.file, &args.output) {
        (Some(file), _) => image::load_png(file),
        (None, Some(output)) => wayland::capture_region(output, args.region),
        (None, None) => match wayland::select() {
            Ok(Some(image)) => Ok(image),
            Ok(None) => return ExitCode::from(1), // cancelled, nothing to say
            Err(e) => Err(e),
        },
    };
    let image = match image {
        Ok(image) => image,
        Err(e) => return fail(&e),
    };
    if let Some(path) = &args.save
        && let Err(e) = image::save_png(path, &image)
    {
        return fail(&e);
    }
    let value = match infer(&image) {
        Ok(value) => value,
        Err(e) => return fail(&e),
    };
    drop(image);

    if args.json {
        println!("{}", pretty(&value));
        return ExitCode::SUCCESS;
    }

    let record = match Record::from_value(value) {
        Ok(record) => record,
        Err(e) => return fail(&format!("unexpected model output: {e}")),
    };
    let (text, description) = (record.text(), record.describe());
    println!("--- text\n{text}\n--- description\n{description}");
    if text.is_empty() {
        notify("No text found", head(&description, 300));
    } else if args.no_clipboard || copy_to_clipboard(&text) {
        notify("Text copied", head(&text, 300));
    } else {
        notify(
            "Could not copy text",
            "No clipboard method worked; the text is on stdout",
        );
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1).peekable();
    if argv.peek().is_some_and(|a| a == wlclip::OWNER_FLAG) {
        return ExitCode::from(wlclip::run_owner() as u8);
    }
    match parse_args(argv) {
        Parsed::Run(args) => run(args),
        Parsed::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Parsed::Bad(message) => {
            eprintln!("ss-ocr: {message}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_and_tail_count_characters_not_bytes() {
        assert_eq!(head("héllo wörld", 5), "héllo");
        assert_eq!(tail("héllo wörld", 5), "wörld");
        assert_eq!(head("abc", 10), "abc");
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("abc", 3), "abc");
        assert_eq!(tail("abcd", 3), "bcd");
        assert_eq!(head("", 3), "");
    }

    #[test]
    fn json_is_indented_by_one_space_and_keeps_key_order() {
        let v: Value = serde_json::from_str(r#"{"b": [1, 2], "a": {"c": null}}"#).unwrap();
        assert_eq!(
            pretty(&v),
            "{\n \"b\": [\n  1,\n  2\n ],\n \"a\": {\n  \"c\": null\n }\n}"
        );
    }

    fn parse(args: &[&str]) -> Parsed {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn arguments() {
        let Parsed::Run(a) = parse(&["--file", "x.png", "--json", "--no-notify"]) else {
            panic!()
        };
        assert_eq!(a.file.as_deref(), Some(Path::new("x.png")));
        assert!(a.json && a.no_notify && !a.no_clipboard);
        let Parsed::Run(a) = parse(&["--file=y.png", "--no-clipboard"]) else {
            panic!()
        };
        assert_eq!(a.file.as_deref(), Some(Path::new("y.png")));
        assert!(a.no_clipboard);
        assert!(matches!(parse(&["--help"]), Parsed::Help));
        assert!(matches!(parse(&["--file"]), Parsed::Bad(_)));
        assert!(matches!(parse(&["--nope"]), Parsed::Bad(_)));

        let Parsed::Run(a) = parse(&["--output", "eDP-1", "--region=10,20,300x40", "--save", "/tmp/x.png"]) else {
            panic!()
        };
        assert_eq!(a.output.as_deref(), Some("eDP-1"));
        assert_eq!(a.region, Some(Rect::new(10, 20, 300, 40)));
        assert_eq!(a.save.as_deref(), Some(Path::new("/tmp/x.png")));
        let Parsed::Run(a) = parse(&["--outputs"]) else {
            panic!()
        };
        assert!(a.outputs);
        assert!(
            matches!(parse(&["--region", "0,0,10x10"]), Parsed::Bad(_)),
            "a region needs an output"
        );
        assert!(matches!(parse(&["--output", "a", "--file", "b"]), Parsed::Bad(_)));
        assert!(matches!(
            parse(&["--output", "a", "--region", "0,0,10"]),
            Parsed::Bad(_)
        ));
    }

    #[test]
    fn regions() {
        assert_eq!(parse_region("0,0,640x480"), Some(Rect::new(0, 0, 640, 480)));
        assert_eq!(parse_region("12, 34, 5x6"), Some(Rect::new(12, 34, 5, 6)));
        for bad in ["", "1,2,3", "1,2,0x5", "-1,2,3x4", "1,2,3x", "a,b,cxd", "1,2,3x4,5"] {
            assert_eq!(parse_region(bad), None, "{bad}");
        }
    }
}
