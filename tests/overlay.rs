//! End to end: a headless sway shows the sample image, the binary freezes it, a drag is
//! injected through a virtual pointer, and the text that comes out is checked.
//!
//! Each test starts its own sway, so they run side by side. Without sway on `PATH` the tests
//! pass without doing anything, unless `SS_OCR_E2E` is set, as it is in CI: then a missing
//! sway is a failure.
//!
//! The output is always 900 by 420 logical pixels, the size of the sample, whatever its mode,
//! scale and transform. Rotated and flipped outputs are the point: the frame then arrives in
//! the panel's orientation and only reads as text if the crop turns it upright.

mod common;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{BINARY, ROOT, check_sample};
use wayland_client::protocol::{wl_pointer::ButtonState, wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const LOGICAL: (u32, u32) = (900, 420);
const PATIENCE: Duration = Duration::from_secs(240);
const NOBODY: u32 = 65534;

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// A sway on the headless backend, with its own runtime directory. Killed when dropped.
struct Sway {
    /// `None` for a compositor somebody else started.
    child: Option<Child>,
    runtime: PathBuf,
    display: String,
    output: String,
}

impl Sway {
    /// `None` when there is no sway to start and the tests may be skipped.
    fn start(name: &str, mode: (u32, u32), scale: &str, transform: &str) -> Option<Self> {
        // `SS_OCR_E2E_COMPOSITOR=runtime-dir:socket:output` runs the tests against a compositor
        // that is already up and shows the sample on a 900x420 output, instead of starting
        // sway. That is how the overlay was tried on niri (see docs/overlay-design.md).
        if let Ok(given) = std::env::var("SS_OCR_E2E_COMPOSITOR") {
            let mut parts = given.splitn(3, ':').map(str::to_owned);
            let (runtime, display, output) = (parts.next()?, parts.next()?, parts.next()?);
            let supported = mode == (LOGICAL.0, LOGICAL.1) && scale == "1" && transform == "normal";
            return supported.then(|| Self {
                child: None,
                runtime: runtime.into(),
                display,
                output,
            });
        }
        if !on_path("sway") {
            assert!(
                std::env::var_os("SS_OCR_E2E").is_none(),
                "SS_OCR_E2E is set but sway is not installed"
            );
            eprintln!("sway is not installed: skipping");
            return None;
        }
        let runtime = std::env::temp_dir().join(format!("ss-ocr-e2e-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runtime);
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let config = runtime.join("config");
        std::fs::write(
            &config,
            format!(
                "output HEADLESS-1 mode --custom {}x{}@60Hz scale {scale} transform {transform} bg {ROOT}/sample.png fill\n",
                mode.0, mode.1
            ),
        )
        .unwrap();
        let mut command = Command::new("sway");
        // sway refuses to run as root, which is what a CI container is: give it "nobody".
        if std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap()) == 0 {
            std::os::unix::fs::chown(&runtime, Some(NOBODY), Some(NOBODY)).unwrap();
            std::os::unix::process::CommandExt::uid(&mut command, NOBODY);
            std::os::unix::process::CommandExt::gid(&mut command, NOBODY);
        }
        let child = command
            .arg("--config")
            .arg(&config)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("HOME", &runtime)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("SWAYSOCK")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sway starts");
        let mut sway = Self {
            child: Some(child),
            runtime,
            display: String::new(),
            output: "HEADLESS-1".into(),
        };
        let started = Instant::now();
        loop {
            let socket = std::fs::read_dir(&sway.runtime).unwrap().flatten().find_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                (name.starts_with("wayland-") && !name.ends_with(".lock")).then_some(name)
            });
            if let Some(socket) = socket {
                sway.display = socket;
                return Some(sway);
            }
            let running = sway.child.as_mut().is_some_and(|c| c.try_wait().unwrap().is_none());
            assert!(running, "sway exited at once");
            assert!(started.elapsed() < PATIENCE, "sway did not create a socket");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn ss_ocr(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(args)
            .args(["--no-clipboard", "--no-notify"])
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("WAYLAND_DISPLAY", &self.display)
            .env("SS_OCR_TRACE", "1");
        command
    }

    /// Wait until the wallpaper is on screen, by reading the output until the text is there.
    /// This is also the test of the capture without an overlay.
    fn wait_for_wallpaper(&self) {
        let started = Instant::now();
        loop {
            let out = self.ss_ocr(&["--output", &self.output]).output().unwrap();
            let verdict = check_sample(&String::from_utf8_lossy(&out.stdout));
            if out.status.success() && verdict.is_ok() {
                return;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "the sample never showed up on the output: {verdict:?}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for Sway {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&self.runtime);
        }
    }
}

/// A Wayland client that owns a virtual pointer.
struct Mouse {
    queue: EventQueue<Globals>,
    globals: Globals,
    pointer: ZwlrVirtualPointerV1,
    clock: u32,
}

#[derive(Default)]
struct Globals {
    seat: Option<WlSeat>,
    manager: Option<ZwlrVirtualPointerManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
    fn event(
        globals: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event {
            match interface.as_str() {
                "wl_seat" => globals.seat = Some(registry.bind(name, 1, qh, ())),
                "zwlr_virtual_pointer_manager_v1" => globals.manager = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}
delegate_noop!(Globals: ignore WlSeat);
delegate_noop!(Globals: ZwlrVirtualPointerManagerV1);
delegate_noop!(Globals: ZwlrVirtualPointerV1);

impl Mouse {
    fn connect(runtime: &Path, display: &str) -> Self {
        let stream = std::os::unix::net::UnixStream::connect(runtime.join(display)).expect("sway's socket");
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        connection.display().get_registry(&qh, ());
        let mut globals = Globals::default();
        queue.roundtrip(&mut globals).unwrap();
        let manager = globals.manager.as_ref().expect("sway has virtual pointers");
        let pointer = manager.create_virtual_pointer(globals.seat.as_ref(), &qh, ());
        let mut mouse = Self {
            queue,
            globals,
            pointer,
            clock: 0,
        };
        mouse.settle();
        mouse
    }

    /// Let sway act on what was sent, and give the overlay a moment to react to it.
    fn settle(&mut self) {
        self.queue.roundtrip(&mut self.globals).unwrap();
        std::thread::sleep(Duration::from_millis(60));
    }

    fn tick(&mut self) -> u32 {
        self.clock += 10;
        self.clock
    }

    fn move_to(&mut self, x: u32, y: u32) {
        let time = self.tick();
        self.pointer.motion_absolute(time, x, y, LOGICAL.0, LOGICAL.1);
        self.pointer.frame();
        self.settle();
    }

    /// Put the pointer in the bottom right corner before anything is captured. A headless
    /// compositor draws its cursor into the frame itself, so a capture includes it even when
    /// asked not to; down there it is out of every rectangle the tests select.
    fn park(&mut self) {
        self.move_to(LOGICAL.0 - 1, LOGICAL.1 - 1);
    }

    fn button(&mut self, button: u32, state: ButtonState) {
        let time = self.tick();
        self.pointer.button(time, button, state);
        self.pointer.frame();
        self.settle();
    }
}

/// Start the binary with its overlay and wait until the overlay is on screen.
fn start_overlay(sway: &Sway, args: &[&str]) -> (Child, std::thread::JoinHandle<String>) {
    let mut child = sway
        .ss_ocr(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut log = String::new();
    loop {
        let mut line = String::new();
        assert!(
            stderr.read_line(&mut line).unwrap() > 0,
            "the binary ended before its overlay was up:\n{log}"
        );
        log.push_str(&line);
        if line.contains("overlay ready") {
            break;
        }
    }
    // Keep draining stderr so the binary never blocks on a full pipe.
    let rest = std::thread::spawn(move || {
        let mut log = log;
        let _ = std::io::Read::read_to_string(&mut stderr, &mut log);
        log
    });
    (child, rest)
}

/// Drag from `from` to `to` (logical pixels) on an output set up as given, and check that the
/// image handed to the model is that part of the sample: the right place, the right way up.
///
/// The pixels are compared, not the text: what the model makes of an arbitrary crop is not
/// what is under test here. `scale` is how many pixels a logical pixel is.
fn drag_selects(name: &str, mode: (u32, u32), scale: &str, transform: &str, from: (u32, u32), to: (u32, u32)) {
    let Some(sway) = Sway::start(name, mode, scale, transform) else {
        return;
    };
    sway.wait_for_wallpaper();
    let mut mouse = Mouse::connect(&sway.runtime, &sway.display);
    mouse.park();
    let saved = sway.runtime.join("selection.png");
    // sway runs as "nobody" when the tests run as root, and the directory is its own.
    let saved = if std::fs::File::create(&saved).is_ok() {
        saved
    } else {
        std::env::temp_dir().join(format!("ss-ocr-e2e-{name}.png"))
    };
    let (child, log) = start_overlay(&sway, &["--save", saved.to_str().unwrap()]);

    mouse.move_to(from.0, from.1);
    mouse.button(BTN_LEFT, ButtonState::Pressed);
    mouse.move_to((from.0 + to.0) / 2, from.1); // not in a straight line
    mouse.move_to(to.0 + 40, to.1 + 30); // past the target and back
    mouse.move_to(to.0, to.1);
    mouse.button(BTN_LEFT, ButtonState::Released);

    let out = child.wait_with_output().unwrap();
    let log = log.join().unwrap();
    assert!(out.status.success(), "exit {}\n{log}", out.status);

    let factor: f64 = scale.parse().unwrap();
    let (x, y, w, h) = (from.0, from.1, to.0 - from.0, to.1 - from.1);
    let (got_w, got_h, got) = common::load_rgb(&saved);
    let _ = std::fs::remove_file(&saved);
    let expect = |logical: u32| (logical as f64 * factor).round() as i64;
    assert!(
        (got_w as i64 - expect(w)).abs() <= 1 && (got_h as i64 - expect(h)).abs() <= 1,
        "selected {w}x{h} logical at scale {scale}, got {got_w}x{got_h} pixels\n{log}"
    );
    // Compare every selected pixel with the sample at the same place, nearest neighbour.
    let (sample_w, sample_h, sample) = common::load_rgb(Path::new(&format!("{ROOT}/sample.png")));
    assert_eq!((sample_w, sample_h), LOGICAL);
    let mut difference = 0u64;
    for py in 0..got_h {
        for px in 0..got_w {
            let sx = (x + (px as f64 / factor) as u32).min(sample_w - 1);
            let sy = (y + (py as f64 / factor) as u32).min(sample_h - 1);
            let (a, b) = ((py * got_w + px) as usize * 3, (sy * sample_w + sx) as usize * 3);
            difference += (0..3).map(|c| got[a + c].abs_diff(sample[b + c]) as u64).sum::<u64>();
        }
    }
    let mean = difference as f64 / (got_w as f64 * got_h as f64 * 3.0);
    // At scale 1 the pixels are the sample's own. Scaled, the wallpaper is a resampled sample,
    // so edges differ a little; a wrong place or orientation is far beyond either limit.
    let limit = if factor == 1.0 { 0.5 } else { 6.0 };
    assert!(
        mean <= limit,
        "the selection differs from the sample by {mean:.2} per channel on average (limit {limit})\n{log}"
    );
}

const CORNER_TO_CORNER: ((u32, u32), (u32, u32)) = ((3, 3), (897, 417));
/// The first two lines of the sample, well away from the middle of the screen.
const TOP_LEFT_PART: ((u32, u32), (u32, u32)) = ((10, 20), (600, 140));

fn both_selections(name: &str, mode: (u32, u32), scale: &str, transform: &str) {
    for (i, (from, to)) in [CORNER_TO_CORNER, TOP_LEFT_PART].into_iter().enumerate() {
        drag_selects(&format!("{name}-{i}"), mode, scale, transform, from, to);
    }
}

#[test]
fn plain_output() {
    both_selections("plain", (900, 420), "1", "normal");
}

#[test]
fn scale_two() {
    both_selections("scale2", (1800, 840), "2", "normal");
}

#[test]
fn fractional_scale() {
    both_selections("scale15", (1350, 630), "1.5", "normal");
}

#[test]
fn rotated_90() {
    both_selections("r90", (420, 900), "1", "90");
}

#[test]
fn rotated_180() {
    both_selections("r180", (900, 420), "1", "180");
}

#[test]
fn rotated_270() {
    both_selections("r270", (420, 900), "1", "270");
}

#[test]
fn flipped() {
    both_selections("f", (900, 420), "1", "flipped");
}

#[test]
fn flipped_90() {
    both_selections("f90", (420, 900), "1", "flipped-90");
}

#[test]
fn flipped_180() {
    both_selections("f180", (900, 420), "1", "flipped-180");
}

#[test]
fn flipped_270_with_fractional_scale() {
    both_selections("f270", (630, 1350), "1.5", "flipped-270");
}

/// A tight selection of two lines comes out as those two lines. Without the margin that
/// `pad_for_model` adds, the model returns this very selection as overlapping fragments.
#[test]
fn a_tight_selection_reads_its_text() {
    let Some(sway) = Sway::start("tight", (900, 420), "1", "normal") else {
        return;
    };
    sway.wait_for_wallpaper();
    let mut mouse = Mouse::connect(&sway.runtime, &sway.display);
    mouse.park();
    let (child, log) = start_overlay(&sway, &[]);
    let (from, to) = TOP_LEFT_PART;
    mouse.move_to(from.0, from.1);
    mouse.button(BTN_LEFT, ButtonState::Pressed);
    mouse.move_to(to.0, to.1);
    mouse.button(BTN_LEFT, ButtonState::Released);
    let out = child.wait_with_output().unwrap();
    let log = log.join().unwrap();
    assert!(out.status.success(), "exit {}\n{log}", out.status);
    if let Err(why) = common::check_sample_lines(&String::from_utf8_lossy(&out.stdout), 0..2) {
        panic!("{why}\n{log}");
    }
}

/// Whatever is on screen: dragging a rectangle must hand the model the very pixels that a
/// direct capture of that rectangle gives. Needs no wallpaper, so it also runs against a
/// compositor given through `SS_OCR_E2E_COMPOSITOR`.
#[test]
fn a_selection_is_the_same_pixels_as_a_direct_capture() {
    let Some(sway) = Sway::start("same", (900, 420), "1", "normal") else {
        return;
    };
    if sway.child.is_some() {
        sway.wait_for_wallpaper();
    }
    let file = |part: &str| std::env::temp_dir().join(format!("ss-ocr-e2e-{}-{part}.png", std::process::id()));
    let (direct, dragged) = (file("direct"), file("dragged"));

    let mut mouse = Mouse::connect(&sway.runtime, &sway.display);
    mouse.park();

    let out = sway
        .ss_ocr(&[
            "--output",
            &sway.output,
            "--region",
            "10,20,590x120",
            "--save",
            direct.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let (child, log) = start_overlay(&sway, &["--save", dragged.to_str().unwrap()]);
    mouse.move_to(10, 20);
    mouse.button(BTN_LEFT, ButtonState::Pressed);
    mouse.move_to(300, 300);
    mouse.move_to(600, 140);
    mouse.button(BTN_LEFT, ButtonState::Released);
    let out = child.wait_with_output().unwrap();
    let log = log.join().unwrap();
    assert!(out.status.success(), "exit {}\n{log}", out.status);

    let (a, b) = (common::load_rgb(&direct), common::load_rgb(&dragged));
    let _ = (std::fs::remove_file(&direct), std::fs::remove_file(&dragged));
    assert_eq!((a.0, a.1), (590, 120), "{log}");
    assert_eq!((b.0, b.1), (590, 120), "{log}");
    let differing: Vec<(usize, usize)> = (0..590 * 120)
        .filter(|i| a.2[i * 3..i * 3 + 3] != b.2[i * 3..i * 3 + 3])
        .map(|i| (i % 590, i / 590))
        .collect();
    let (xs, ys) = (differing.iter().map(|p| p.0), differing.iter().map(|p| p.1));
    assert!(
        differing.is_empty(),
        "the dragged selection and the direct capture differ in {} pixels, within x {:?}..={:?}, y {:?}..={:?}\n{log}",
        differing.len(),
        xs.clone().min(),
        xs.max(),
        ys.clone().min(),
        ys.max()
    );
    assert!(
        a.2.iter().any(|v| *v != a.2[0]),
        "the capture is one flat colour: nothing was on screen"
    );
}

#[test]
fn right_click_cancels() {
    let Some(sway) = Sway::start("cancel", (900, 420), "1", "normal") else {
        return;
    };
    let mut mouse = Mouse::connect(&sway.runtime, &sway.display);
    let (child, log) = start_overlay(&sway, &[]);
    mouse.move_to(100, 100);
    mouse.button(BTN_LEFT, ButtonState::Pressed);
    mouse.move_to(400, 300);
    mouse.button(BTN_RIGHT, ButtonState::Pressed);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", log.join().unwrap());
    assert!(out.stdout.is_empty());
}

#[test]
fn a_click_without_a_drag_cancels() {
    let Some(sway) = Sway::start("click", (900, 420), "1", "normal") else {
        return;
    };
    let mut mouse = Mouse::connect(&sway.runtime, &sway.display);
    let (child, log) = start_overlay(&sway, &[]);
    mouse.move_to(100, 100);
    mouse.button(BTN_LEFT, ButtonState::Pressed);
    mouse.button(BTN_LEFT, ButtonState::Released);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", log.join().unwrap());
}

#[test]
fn outputs_are_listed() {
    let Some(sway) = Sway::start("list", (420, 900), "1", "90") else {
        return;
    };
    // sway's config turns clockwise, the protocol counts counter-clockwise: 90 there is 270 here.
    let out = sway.ss_ocr(&["--outputs"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        stdout.contains("HEADLESS-1: mode 420x900, transform R270; frame 420x900"),
        "{stdout}"
    );
    assert!(stdout.contains("upright 900x420"), "{stdout}");
}

#[test]
fn an_unknown_output_is_an_error_that_names_the_real_ones() {
    let Some(sway) = Sway::start("unknown", (900, 420), "1", "normal") else {
        return;
    };
    let out = sway.ss_ocr(&["--output", "DP-9"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("HEADLESS-1"));
}
