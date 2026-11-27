# ss-ocr

Run `shot2text.py` from a key binding, select a region, and a small local vision model reads it. Recognised text lands on the clipboard and in a notification; when there is no text the notification shows a short description and the clipboard is left alone.

## State (2026-11-27)

Proof of concept. v0.2.0 released (cutting dependencies). The next release is more dependency cutting, possibly a Rust rewrite.

Done and verified:

- Inference: `cactus-compute` 4.2.7 with its Mirage model (51 M parameters, about 22 MB) runs on this CPU-only x86_64 machine, in a container with no network. About 2 s per screenshot end to end, of which about 1.2 s is the model.
- `./shot2text.py --file sample.png --no-clipboard --no-notify` reads the generated sample correctly apart from two punctuation slips.

Not yet verified:

- The interactive path (slurp for the selection, grim for the grab) has not been run by an agent, because it takes over the screen. Esc in slurp makes the script exit at once.

Selection uses slurp and grim, so it runs on any compositor those support. Binding it to a key is up to you: point your compositor's keybind at `shot2text.py`. The screen is not frozen during selection.

Clipboard: on Wayland the script sets the clipboard itself, with no wl-clipboard. `wlclip.py` speaks the Wayland protocol directly (ext-data-control-v1, or the older wlr-data-control) and forks a small background process that serves pastes until something else takes the clipboard. Verified on niri only. Compositors without a data-control protocol (GNOME at the time of writing) and X11 sessions fall back to `wl-copy`, `xclip` or `xsel` if one is installed; those fallbacks are untested. With none available the text is printed to stdout and the script exits with status 3.

Notifications are optional: they use `notify-send` (libnotify) and a running notification daemon when available, and are skipped silently otherwise. The result still goes to the clipboard.

Containers: the script uses podman if present, else docker. It is developed and tested with podman only; docker and kiri should work too but are untested. Set `SS_OCR_RUNTIME` to any docker-compatible CLI to override, and `SS_OCR_IMAGE` to use a different image tag (default `ss-ocr`).

## Files

- `shot2text.py`: host side, standard library only. Triggers the screenshot, runs the container, formats the result, copies and notifies.
- `wlclip.py`: native Wayland clipboard setter, standard library only.
- `infer.py` and `Containerfile`: container side. Engine and weights are baked into the image at build time so it runs offline.
- `sample.png`: generated test image.

## Build and run

```sh
podman build -t ss-ocr .     # or: docker build -t ss-ocr .
./shot2text.py                      # select a region, result goes to the clipboard
./shot2text.py --file sample.png    # skip the screenshot
./shot2text.py --file sample.png --json   # the model's raw record
```

## Model notes

- Mirage returns one JSON record: scene, objects with boxes and masks, text lines with boxes and scores, relations, and a reasoning trace. It also has `extract(image, schema)` for structured answers. Its text reader is Latin script only.
- LFM2.5-VL (450M, 1.6B) is the other candidate, for free-form descriptions and questions about the image. Cactus's engine package for it (`cactus-engine` 2.2.2) ships wheels for arm64 only, so on this machine it would run through llama.cpp with LiquidAI's GGUF files. Not tried yet.

## Ideas for the plan

- Keep the model loaded in a small daemon; a cold start per keypress is most of the 2 s.
- A second mode or key for "describe" and for asking a question about the selection, backed by LFM2.5-VL.
- Freeze the screen during selection (grab the whole output first, select on the still, then crop).
- Measure text accuracy on real screenshots (code, small fonts, light and dark themes) before choosing the default model.
