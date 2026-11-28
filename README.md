# ss-ocr

Press a key, the screen freezes, drag a rectangle, and a small local vision model reads what is in it. Recognised text lands on the clipboard and in a notification; when there is no text the notification shows a short description and the clipboard is left alone.

It is one compiled binary (about 24 MB, of which 21.6 MB is the model). The inference engine, the model weights, the screen capture and the selection overlay are all in it: no Python, no container, no grim or slurp, no network at run time. The only shared libraries it needs are glibc and libgcc_s.

For Hyprland, niri and sway. Linux and Wayland only, by intent: no Windows, macOS or X11 support is planned.

## State (2026-11-27)

Proof of concept. v0.4.0 replaces grim and slurp with built-in capture and a selection overlay, and renames the binary from `shot2text` to `ss-ocr`. v0.3.0 was the Rust rewrite with the engine and model built in; v0.2.0 the Python host plus a container.

Per compositor:

| Compositor | Status |
|---|---|
| sway | **Tested in CI** on every push: sway 1.7, headless, with a virtual pointer. Selections are compared pixel for pixel in all eight output transforms and at scale 1, 1.5 and 2. |
| niri | **Tested by hand, in a container**: niri 26.04 nested in a headless sway. A dragged selection equals a direct capture of the same pixels, and both cancel paths work. On a real niri session with four outputs (scales 1, 1.4, 1.45, one rotated) the capture was run and reads text on the rotated output; the overlay itself has not been run there. |
| Hyprland | **Expected, never run.** It offers the same protocols. |

Done and verified (x86_64):

- Inference: the Cactus engine (release 4.1.4, the one `cactus-compute` 4.2.7 pins) runs Mirage (51 M parameters, `mirage.cact`, 21.6 MB) in-process, CPU only. About 1.3 s per reading, loading the model included.
- Capture on the four-output niri machine: all outputs in about 45 ms together, as XRGB8888, the rotated one in panel orientation.
- `ss-ocr --file sample.png` reads the sample; across machines the reading differs by a character or two, which the tests allow for.
- Native Wayland clipboard on niri: text set, pasted twice with wl-paste.
- Builds on Debian 12 (libc++ 14, glibc 2.36: what CI and releases use), Debian 13 and Fedora 44.

Known limits:

- **Esc** is matched on its key code, without a keymap. A layout that maps another key to Escape (caps:escape) is not honoured; right click cancels too. Esc has no end-to-end test, the other inputs do.
- **Touch** selection is implemented and has no end-to-end test.
- **A selection stays on one output.** Every output freezes and can be selected on; one rectangle does not span two.
- **The mouse cursor can be in the frozen picture** where the compositor draws it in software (seen on headless sway). With hardware cursors, the usual case, it is not.
- **Pixel formats**: the four 8-bit RGB orders. A compositor capturing in 10-bit gets an error naming the format.
- **Reading quality**: Mirage is small. It drops a closing bracket or reads `.` for `:` now and then, and tight selections only read well because of the margin described below, which was tuned on one image.
- Anything but x86_64 Linux is untried. `scripts/fetch-engine.sh` knows the aarch64 archive's digest, but nothing was built or run there.

## How it works

Bind a key in your compositor to the `ss-ocr` binary. With no arguments it captures every output, shows each capture back as a full-screen overlay so the screen looks frozen, and waits for a drag with mouse or finger. Esc, right click or a click without a drag cancels. On release the overlay goes away at once and the selected pixels go to the model.

Capture and overlay (`src/wayland.rs`): capture is `wlr-screencopy` into shared memory. The overlay is one `wlr-layer-shell` surface per output showing that output's own frame, stretched by `wp_viewporter` to the output's logical size so it lands on the physical pixels at any scale. The dimming, the outline, the corner brackets and the guides through the pointer are subsurfaces of one pixel each that the compositor stretches, so a pointer move only moves rectangles and nothing is ever drawn by us. The look is specified in `docs/overlay-design.md` and can be tried in `docs/overlay-mockup.html`. A compositor without these protocols gets an error that names what is missing; `--file` still works there.

Without the overlay: `--output NAME` reads a whole output, `--region X,Y,WxH` a part of it (in that output's pixels), `--outputs` lists what the compositor reports and how each capture came back, `--save PATH` writes the image that was read. These show nothing on screen and take no focus. `SS_OCR_TRACE=1` logs what happens on stderr.

Geometry (`src/geometry.rs`) and selection (`src/select.rs`) hold all the arithmetic and have no Wayland in them: logical coordinates to pixels at fractional scales, the eight output transforms, where each rectangle of the overlay goes. They are unit-tested; the end-to-end tests then check the same on a real compositor.

Margin for the model (`src/image.rs`, `pad_for_model`): Mirage reads text that fills the frame badly. A tight selection of one or two lines came back as overlapping fragments ("Error: CO nnection refused (Os (OS error 111)"). Centred on a larger canvas of its border colour, with a margin of half its shorter side and never more than twice as wide as high, the same pixels read cleanly. That was measured on seven crops of `sample.png` and nothing else, so treat the numbers as a first guess. Files given with `--file` are not padded. Positions in `--json` are moved back to be relative to the selection.

Inference: `src/engine.rs` declares three functions of the engine's C ABI (`cactus_load`, `cactus_models`, `cactus_describe`, from `cactus.h`) and wraps them for Mirage. The engine is Cactus Compute's prebuilt `libcactus.a`; as far as we found, its source is not published, only the binaries, which Cactus Compute releases on Hugging Face under Apache-2.0 (the weights are Apache-2.0 too). Weights are embedded with `include_bytes!`, and `SS_OCR_WEIGHTS=/path/to/other.cact` swaps them at run time. `--file` takes PNG only.

Why our own bindings: the Rust crates `cactus-sys` and `cactus-rs` are not official. They come from an individual's repo (`hxphsts/cactus-rs`), and Cactus Compute's own repo contains no Rust. Three functions did not justify a third-party build script that downloads and links binaries. If you want them anyway, `cactus-sys` also solves the linking below.

Linking: `libcactus.a` was built against LLVM's libc++, not libstdc++, so `build.rs` links static `libc++` and `libc++abi`. Older libc++ (14 on Debian 12, 19 on Debian 13) lacks `std::__1::__hash_memory`, which the engine needs (libc++ 22 on Fedora 44 has it); `shim/libcxx_compat.c` supplies a weak copy so such systems link too.

Clipboard: the program sets the clipboard itself, with no wl-clipboard. `src/wlclip.rs` speaks the Wayland protocol directly (ext-data-control-v1, or the older wlr-data-control) and starts a small background copy of the same binary (`ss-ocr --clipboard-owner`, an internal flag) that serves pastes until something else takes the clipboard. If the compositor refuses, the text is on stdout and the exit status is 3. `wlclip.rs` still has its own hand-written wire code; the overlay uses the `wayland-client` crates.

Notifications are optional: they use `notify-send` (libnotify) and a running notification daemon when available, and are skipped silently otherwise. The result still goes to the clipboard.

Exit codes: 0 done, 1 selection cancelled, 2 failure (capture, image, model), 3 the clipboard could not be set.

## Releases and CI

Merging a pull request is the whole process. `main` is protected: changes arrive through a pull request, which merges once CI is green. CI checks every push; a merge to `main` that changes `version` in `Cargo.toml` is tagged and released automatically, with the binary attached and notes generated from the commit subjects. `AGENTS.md` describes the cadence and how to write those subjects.

## Files

- `Cargo.toml`, `Cargo.lock`: one crate, binary `ss-ocr`. Dependencies: `wayland-client`, `wayland-protocols`, `wayland-protocols-wlr` (pure Rust, nothing linked at run time), `rustix`, `serde`, `serde_json` (with `preserve_order`: the scene description follows the model's key order), `png`; `cc` at build time.
- `build.rs`, `shim/libcxx_compat.c`: link the engine and libc++ statically.
- `scripts/fetch-engine.sh`: downloads the pinned `libcactus.a` and `mirage.cact` into `vendor/` (git-ignored) and checks their SHA-256. The pins live in that script.
- `src/main.rs`: command line, the flow, notifications.
- `src/wayland.rs`: capture and the selection overlay.
- `src/geometry.rs`: rectangles, scales, output transforms, cropping.
- `src/select.rs`: the selection's states and the layout of the overlay's rectangles.
- `src/engine.rs`: the engine's C ABI and the safe Mirage wrapper.
- `src/image.rs`: PNG in and out, and the margin around a selection.
- `src/record.rs`: Mirage's record to lines of text and a description.
- `src/wlclip.rs`: native Wayland clipboard setter.
- `sample.png`: generated test image. `tests/golden/sample.txt`: what it says.
- `tests/sample.rs`: runs the binary on the sample and allows a few wrong characters per line, because the model's reading differs slightly between CPUs.
- `tests/overlay.rs`: starts a headless sway, shows the sample, drives the real overlay with a virtual pointer. Skipped where sway is not installed, unless `SS_OCR_E2E` is set.
- `docs/overlay-design.md`, `docs/overlay-mockup.html`: the overlay's design, what was found building it, and its look.
- `.github/workflows/ci.yml`: checks, and the release on a version bump.
- `AGENTS.md` (and `CLAUDE.md`, which includes it): scope, and how changes travel from a commit to a release.

## Build and run

You need a C compiler and static libc++ (Debian/Ubuntu: `apt install libc++-dev libc++abi-dev`; Fedora: `dnf install libcxx-static libcxxabi-static`). Set `LIBCXX_DIR` if `build.rs` cannot find them.

```sh
scripts/fetch-engine.sh      # once: engine and weights into vendor/
cargo build --release
./target/release/ss-ocr                      # freeze, drag, the text goes to the clipboard
./target/release/ss-ocr --outputs            # what the compositor reports, nothing shown
./target/release/ss-ocr --output eDP-1 --region 0,0,800x200   # read a part of an output
./target/release/ss-ocr --file sample.png    # read a PNG
./target/release/ss-ocr --file sample.png --json   # the model's raw record
cargo test                   # unit tests, the model on sample.png, and the overlay on sway if installed
```

On an immutable host with no `cc`, build in a container (the binary runs fine on the host afterwards):

```sh
podman run --rm -v "$PWD:/work:Z" -v cargo-registry:/usr/local/cargo/registry -w /work \
  docker.io/library/rust:1.100-slim-bookworm sh -c \
  'apt-get update && apt-get install -y libc++-dev libc++abi-dev sway swaybg && cargo test && cargo build --release'
```

To run the overlay tests against a compositor that is already up (this is how niri was tried, nested in a headless sway), set `SS_OCR_E2E_COMPOSITOR=runtime-dir:socket:output`; `tests/overlay.rs` explains what it then expects.

## Model notes

- Mirage returns one JSON record: scene, objects with boxes and masks, text lines with boxes and scores, relations, and a reasoning trace. The engine also takes options for sections, fields, a confidence threshold and a form for structured answers (`cactus_describe`'s options argument; we pass `{}`). Its text reader is Latin script only.
- LFM2.5-VL (450M, 1.6B) is the other candidate, for free-form descriptions and questions about the image. Not tried. Cactus's `cactus-engine` package for it ships wheels for arm64 only; whether the same `libcactus.a` runs it is unchecked.

## Ideas

- Run the overlay on Hyprland, and on a real multi-output niri session, and record what happens.
- Measure reading quality on real screenshots (code, small fonts, light and dark themes), and tune the margin on more than one image.
- Keep the model loaded in a small daemon; loading the weights per keypress is probably most of the 1.3 s (not measured separately).
- A size label next to the selection, which needs text rendering the overlay does not have.
- Enter, or a click without a drag, for "the whole output". Tablet input. Honouring the keymap for Esc.
- A second mode or key for "describe" and for asking a question about the selection.
- Move `wlclip.rs` onto the `wayland-client` crates and drop its hand-written wire code.
- Accept more image formats than PNG for `--file`.
