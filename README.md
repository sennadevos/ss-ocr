# screenshot-to-text PoC

Press Super+O, select a region, and a small local vision model reads it. Recognised text lands on the clipboard and in a notification; when there is no text the notification shows a short description and the clipboard is left alone.

## State (2026-11-27)

Proof of concept, local only, not yet a repo. Next step agreed with Senna: create a GitHub repo under `sennadevos` and write a plan for making it better.

Done and verified:

- Inference: `cactus-compute` 4.2.7 with its Mirage model (51 M parameters, about 22 MB) runs on this CPU-only x86_64 machine, in a container with `--network=none`. About 2 s per screenshot end to end, of which about 1.2 s is the model.
- `./shot2text.py --file sample.png --no-clipboard --no-notify` reads the generated sample correctly apart from two punctuation slips.

Not yet verified:

- The interactive path (slurp for the selection, grim for the grab) has not been run by an agent, because it takes over the screen. Esc in slurp makes the script exit at once.

Selection uses slurp and grim, not niri's screenshot UI: niri 26.04 always copies the picture to the clipboard and gives no signal on cancel. The cost is that the screen is not frozen during selection.

Super+O is bound in the chezmoi source (`dot_config/niri/config.kdl`) and applied, but not committed: the bind points at this scratch folder and must move when the project gets its repo. It replaced `toggle-overview`, which is left commented out beside it.

## Files

- `shot2text.py`: host side, standard library only. Triggers the screenshot, runs the container, formats the result, copies and notifies.
- `infer.py` and `Containerfile`: container side. Engine and weights are baked into the image at build time so it runs offline.
- `sample.png`: generated test image.

## Build and run

```sh
podman build -t screenshot-to-text-poc .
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
