# ss-ocr

Run `shot2text` from a key binding, select a region, and a small local vision model reads it. Recognised text lands on the clipboard and in a notification; when there is no text the notification shows a short description and the clipboard is left alone.

It is one compiled binary (about 23 MB, of which 21.6 MB is the model). The inference engine and the model weights are linked in; there is no Python, no container and no network at run time. The only shared libraries it needs are glibc and libgcc_s.

## State (2026-11-27)

Proof of concept. Linux and Wayland only, by intent: no Windows, macOS or X11 support is planned. v0.3.0 is the Rust rewrite with the engine and model built in; its release carries a linux-x86_64 binary. v0.2.0 was the Python host plus a container.

Done and verified (x86_64):

- Inference: the Cactus engine (release 4.1.4, the one `cactus-compute` 4.2.7 pins) runs Mirage (51 M parameters, `mirage.cact`, 21.6 MB) in-process on this CPU-only machine. About 1.3 s per screenshot end to end, cold start included.
- `shot2text --file sample.png --no-clipboard --no-notify` and `--json` give byte-identical output to the old Python and container version on the same machine. Across machines the reading differs by a character or two (the CI runner reads `client.rs:42:17` correctly, this laptop reads `client.rs.42:17`). Checked with binaries built on Debian 13 (libc++ 19, which needs the shim below) and Fedora 44 (libc++ 22).
- Native Wayland clipboard on niri: text set, pasted twice with wl-paste.
- Unit tests (`cargo test`, 18) and clippy are clean.
- The same build on Debian 12 (libc++ 14, glibc 2.36), which is what CI and releases use.

Not verified:

- The interactive path (slurp for the selection, grim for the grab) has not been run by an agent, because it takes over the screen. Esc in slurp makes the program exit at once.
- Anything but x86_64 Linux. `scripts/fetch-engine.sh` knows the aarch64 archive's digest from the release manifest, but nothing was built or run there.
- Clipboard fallbacks (`wl-copy`, `xclip`, `xsel`) and compositors other than niri.

## How it works

Selection uses slurp and grim, so it runs on any compositor those support. Binding it to a key is up to you: point your compositor's keybind at the `shot2text` binary. The screen is not frozen during selection.

Inference: `src/engine.rs` declares three functions of the engine's C ABI (`cactus_load`, `cactus_models`, `cactus_describe`, from `cactus.h`) and wraps them for Mirage. The engine is Cactus Compute's prebuilt `libcactus.a`; as far as we found, its source is not published, only the binaries, which Cactus Compute releases on Hugging Face under Apache-2.0 (the weights are Apache-2.0 too). Weights are embedded with `include_bytes!`, and `SS_OCR_WEIGHTS=/path/to/other.cact` swaps them at run time. `src/image.rs` decodes the PNG to RGB, so `--file` takes PNG only (grim writes PNG).

Why our own bindings: the Rust crates `cactus-sys` and `cactus-rs` are not official. They come from an individual's repo (`hxphsts/cactus-rs`), and Cactus Compute's own repo contains no Rust. Three functions did not justify a third-party build script that downloads and links binaries. If you want them anyway, `cactus-sys` also solves the linking below.

Linking: `libcactus.a` was built against LLVM's libc++, not libstdc++, so `build.rs` links static `libc++` and `libc++abi`. Debian 13's libc++ 19 lacks `std::__1::__hash_memory`, which the engine needs (libc++ 22 on Fedora 44 has it); `shim/libcxx_compat.c` supplies a weak copy so such systems link too.

Clipboard: on Wayland the program sets the clipboard itself, with no wl-clipboard. `src/wlclip.rs` speaks the Wayland protocol directly (ext-data-control-v1, or the older wlr-data-control) and starts a small background copy of the same binary (`shot2text --clipboard-owner`, an internal flag) that serves pastes until something else takes the clipboard. Compositors without a data-control protocol (GNOME at the time of writing) and X11 sessions fall back to `wl-copy`, `xclip` or `xsel` if one is installed. With none available the text is printed to stdout and the program exits with status 3.

Notifications are optional: they use `notify-send` (libnotify) and a running notification daemon when available, and are skipped silently otherwise. The result still goes to the clipboard.

Exit codes: 0 done, 1 selection cancelled, 2 failure (screenshot, image, model), 3 no clipboard method worked.

## Releases and CI

Pushing is the whole process. CI checks every push; a push to `main` that changes `version` in `Cargo.toml` is tagged and released automatically, with the binary attached and notes generated from the commit subjects. `AGENTS.md` describes the cadence and how to write those subjects.

## Files

- `Cargo.toml`, `Cargo.lock`: one crate, binary `shot2text`. Dependencies: `rustix` (sockets with fd passing), `serde`, `serde_json` (with `preserve_order`: the scene description follows the model's key order), `png`; `cc` at build time.
- `build.rs`, `shim/libcxx_compat.c`: link the engine and libc++ statically.
- `scripts/fetch-engine.sh`: downloads the pinned `libcactus.a` and `mirage.cact` into `vendor/` (git-ignored) and checks their SHA-256. The pins live in that script.
- `src/main.rs`: command line, slurp and grim, clipboard fallbacks, notifications.
- `src/engine.rs`: the engine's C ABI and the safe Mirage wrapper.
- `src/image.rs`: PNG to RGB.
- `src/record.rs`: Mirage's record to lines of text and a description.
- `src/wlclip.rs`: native Wayland clipboard setter.
- `sample.png`: generated test image. `tests/golden/sample.txt`: what it says. `tests/sample.rs` runs the binary on it and allows a few wrong characters per line, because the model's reading differs slightly between CPUs.
- `.github/workflows/ci.yml`: checks, and the release on a version bump.
- `AGENTS.md` (and `CLAUDE.md`, which includes it): how changes travel from a commit to a release.

## Build and run

You need a C compiler and static libc++ (Debian/Ubuntu: `apt install libc++-dev libc++abi-dev`; Fedora: `dnf install libcxx-static libcxxabi-static`). Set `LIBCXX_DIR` if `build.rs` cannot find them.

```sh
scripts/fetch-engine.sh      # once: engine and weights into vendor/
cargo build --release
./target/release/shot2text                      # select a region, result goes to the clipboard
./target/release/shot2text --file sample.png    # skip the screenshot
./target/release/shot2text --file sample.png --json   # the model's raw record
cargo test                   # unit tests, plus the real model on sample.png; no compositor needed
```

On an immutable host with no `cc`, build in a container (the binary runs fine on the host afterwards):

```sh
podman run --rm -v "$PWD:/work:Z" -v cargo-registry:/usr/local/cargo/registry -w /work \
  docker.io/library/rust:1.100-slim sh -c \
  'apt-get update && apt-get install -y libc++-dev libc++abi-dev && cargo build --release'
```

## Model notes

- Mirage returns one JSON record: scene, objects with boxes and masks, text lines with boxes and scores, relations, and a reasoning trace. The engine also takes options for sections, fields, a confidence threshold and a form for structured answers (`cactus_describe`'s options argument; we pass `{}`). Its text reader is Latin script only.
- LFM2.5-VL (450M, 1.6B) is the other candidate, for free-form descriptions and questions about the image. Not tried. Cactus's `cactus-engine` package for it ships wheels for arm64 only; whether the same `libcactus.a` runs it is unchecked.

## Next release

- Replace grim and slurp with a built-in capture and selection overlay that freezes the screen. Design and plan: `docs/overlay-design.md`, look: `docs/overlay-mockup.html` (proposed, not started).
- Rename the binary from `shot2text` to `ss-ocr` (binary name in `Cargo.toml`, release asset name in `.github/workflows/ci.yml`, notification app name, temp directory prefix, usage text, `AGENTS.md`, this README).

## Ideas

- Keep the model loaded in a small daemon; loading the weights per keypress is probably most of the 1.3 s (not measured separately).
- A second mode or key for "describe" and for asking a question about the selection.
- Freeze the screen during selection (grab the whole output first, select on the still, then crop).
- Measure text accuracy on real screenshots (code, small fonts, light and dark themes) before choosing the default model.
- Accept more image formats than PNG for `--file`.
