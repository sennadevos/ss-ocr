# Working on ss-ocr

Read `README.md` first for what the project is, its state and how to build it. This file is about how changes travel from a commit to a release. `CLAUDE.md` only includes this file.

## The cadence

Everything after `git push` is automatic. Do not create tags or releases by hand, and do not upload binaries.

1. **Change and push.** Commit to `main`, or to a branch if you want CI's verdict before it lands. `main` is not protected yet; protection (CI must pass, changes through pull requests) comes when the repo goes public. Until then, a red run on `main` is yours to fix straight away.
2. **CI runs on every push and pull request** (`.github/workflows/ci.yml`, job `build`), in a Debian 12 container:
   - `scripts/fetch-engine.sh` fetches the pinned engine and weights (cached);
   - `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`;
   - `cargo build --release`, then the real model reads `sample.png` and the output must equal `tests/golden/sample.txt`.
3. **A release happens when the version changes.** After a green build on `main`, job `release` reads `version` from `Cargo.toml`. If there is no tag `v<version>` yet, it tags that commit, creates the GitHub release and attaches the binary CI just built and tested, plus its checksum. If the tag exists, nothing happens.

So to release: bump `version` in `Cargo.toml`, run `cargo update --workspace` so `Cargo.lock` follows (CI builds with `--locked`), commit with the subject `Release <version>`, push. That is all.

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

Run what CI runs; the README has the commands and a container recipe for hosts without a C compiler. If you change what the model outputs on `sample.png` on purpose (new engine or weights pins, different line joining), regenerate `tests/golden/sample.txt` in the same commit and say so in the subject.

## Things that are easy to get wrong

- The engine and weights pins live in `scripts/fetch-engine.sh`, with SHA-256 digests. Change the commit, release and digests together, from the upstream manifest; never drop the check.
- `vendor/` and `target/` are git-ignored. Do not commit the engine, the weights or a binary.
- The release asset is built on Debian 12 on purpose, so it runs on glibc 2.36 and newer. Do not move the container to a newer base without a reason.
- Action versions and the Rust image tag in the workflow are pinned. Look up the current release before changing one; do not write a version from memory.
- Keep this file, the README and the workflow in step: if the cadence changes, change all three in one commit.
