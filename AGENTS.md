# Working on ss-ocr

Read `README.md` first for what the project is, its state and how to build it. This file is about how changes travel from a commit to a release. `CLAUDE.md` only includes this file.

## Scope

Linux and Wayland only. No Windows, no macOS, no X11, now or later: do not add code, fallbacks, build targets or abstractions for them. The compositors in scope are Hyprland, niri and sway, which share the protocols the overlay is built on (`wlr-layer-shell`, `wlr-screencopy`, `viewporter`). Others are out of scope until the owner says otherwise; KDE and GNOME would need a different capture path. A compositor is called tested only once someone has run it there; the README keeps the per-compositor status.

The overlay takes over every screen and the keyboard. Never run `ss-ocr` without arguments on the owner's session unless told to. `--outputs`, `--output` and `--file` show nothing and are fine; `--output` reads real screen contents, so do not print or keep what it returns. Test the overlay on a headless sway, which is what `tests/overlay.rs` does.

## The cadence

Everything after the merge is automatic. Do not create tags or releases by hand, and do not upload binaries.

1. **Change on a branch, merge through a pull request.** `main` is protected, for admins too: no direct pushes, no force pushes, and a pull request merges only once the `build` check is green on its last commit. No approval is needed. Merge with a rebase (`gh pr merge --rebase`) so every commit subject reaches `main` as written; a squash replaces them with the pull request title plus `(#n)`, and that is what the release notes would then say.
2. **CI runs on every push and pull request** (`.github/workflows/ci.yml`, job `build`), in a Debian 12 container:
   - `scripts/fetch-engine.sh` fetches the pinned engine and weights (cached);
   - `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, which includes `tests/overlay.rs`: the real overlay on a headless sway, driven by a virtual pointer;
   - `cargo build --release`, then `tests/sample.rs` again against that release binary: the real model reads `sample.png` and each line must be within a few characters of `tests/golden/sample.txt`.
3. **A release happens when the version changes.** After a green build on `main`, job `release` reads `version` from `Cargo.toml`. If there is no tag `v<version>` yet, it tags that commit, creates the GitHub release and attaches the binary CI just built and tested, plus its checksum. If the tag exists, nothing happens.

So to release: bump `version` in `Cargo.toml`, run `cargo update --workspace` so `Cargo.lock` follows (CI builds with `--locked`), commit with the subject `Release <version>`, and merge that through a pull request like any other change. That is all.

Pick the version by what users see: patch for fixes, minor for new behaviour or anything a user must adapt to (a renamed binary, a removed flag or variable). Still 0.x, so there is no major yet.

## Commit subjects are the release notes

The release notes are generated from commit subjects: one bullet per commit since the previous tag, oldest first, verbatim. Merge commits and the `Release <version>` commit are left out. Nobody edits them afterwards, so write each subject for the person reading the release page:

- Say what changed for the user or the project, in plain words, as a complete phrase: `Accept JPEG files for --file`, not `image.rs changes` or `fix`.
- One change per commit. A subject that needs "and" is usually two commits.
- Start with a capital, imperative mood, no trailing full stop, about 70 characters at most.
- No prefixes like `feat:` or `chore:`; they read badly in the notes.
- Internal work still gets an honest subject (`CI: cache the cargo registry`); it shows up in the notes too, so keep it short and clear.
- Detail, reasons and caveats go in the commit body, which the notes do not include.
- Squash fix-ups before pushing: `Fix typo in previous commit` would become a release note.

## Before you push

Run what CI runs; the README has the commands and a container recipe for hosts without a C compiler. `tests/golden/sample.txt` is what `sample.png` really says, not what the model happened to output, so it only changes when the image does. The model's reading differs by a character or two between CPUs (this was seen between a laptop and the CI runner), which is why `tests/sample.rs` allows one wrong character in ten per line, at least two. Do not replace it with an exact comparison, and do not widen the tolerance to make a real regression pass.

## Things that are easy to get wrong

- The engine and weights pins live in `scripts/fetch-engine.sh`, with SHA-256 digests. Change the commit, release and digests together, from the upstream manifest; never drop the check.
- `vendor/` and `target/` are git-ignored. Do not commit the engine, the weights or a binary.
- The release asset is built on Debian 12 on purpose, so it runs on glibc 2.36 and newer. Do not move the container to a newer base without a reason.
- Action versions and the Rust image tag in the workflow are pinned. Look up the current release before changing one; do not write a version from memory.
- Keep this file, the README and the workflow in step: if the cadence changes, change all three in one commit.
