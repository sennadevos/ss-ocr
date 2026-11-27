#!/usr/bin/env python3
"""Select a region, read it with a local vision model, put the text on the clipboard.

Host side of the PoC, standard library only. Bind it to a key in your compositor.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import wlclip

IMAGE = os.environ.get("SS_OCR_IMAGE", "ss-ocr")


def runtime() -> str:
    """Container CLI to use: $SS_OCR_RUNTIME, else podman, else docker.

    Anything with a docker-compatible `run` command works.
    """
    wanted = os.environ.get("SS_OCR_RUNTIME")
    if wanted:
        return wanted
    for name in ("podman", "docker"):
        if shutil.which(name):
            return name
    sys.exit("no container runtime found: install podman or docker, or set SS_OCR_RUNTIME")


def capture(path: Path) -> bool:
    """Select a region with slurp and grab it with grim. False if cancelled (Esc).

    Works on any compositor slurp and grim support. Compositor screenshot UIs
    tend to copy the picture to the clipboard and give no signal on cancel.
    """
    region = subprocess.run(["slurp"], capture_output=True, text=True)
    if region.returncode != 0:
        return False
    subprocess.run(["grim", "-g", region.stdout.strip(), str(path)], check=True)
    return True


# Tried only when the compositor has no data-control protocol (GNOME) or the session is X11.
CLIPBOARD_FALLBACKS = (
    ["wl-copy"],
    ["xclip", "-selection", "clipboard"],
    ["xsel", "--clipboard", "--input"],
)


def copy_to_clipboard(text: str) -> bool:
    """Native Wayland first, then whichever clipboard tool is installed."""
    try:
        wlclip.copy(text)
        return True
    except wlclip.Unsupported as e:
        print(f"native clipboard unavailable: {e}", file=sys.stderr)
    for cmd in CLIPBOARD_FALLBACKS:
        if shutil.which(cmd[0]):
            if subprocess.run(cmd, input=text, text=True, check=False).returncode == 0:
                return True
    return False


def infer(path: Path) -> dict:
    out = subprocess.run(
        [runtime(), "run", "--rm", "--network=none", "--security-opt", "label=disable",
         "-v", f"{path}:/shot.png:ro", IMAGE, "/shot.png"],
        check=True, capture_output=True, text=True,
    ).stdout
    return json.loads(out)


def read_text(record: dict) -> str:
    """Join Mirage's text boxes into lines, top to bottom, left to right."""
    boxes = sorted(record.get("text", []), key=lambda t: (t["bbox"][1] + t["bbox"][3]) / 2)
    lines: list[list[dict]] = []
    for box in boxes:
        x0, y0, x1, y1 = box["bbox"]
        centre = (y0 + y1) / 2
        if lines:
            _, py0, _, py1 = lines[-1][-1]["bbox"]
            if abs(centre - (py0 + py1) / 2) < (py1 - py0) / 2:
                lines[-1].append(box)
                continue
        lines.append([box])
    return "\n".join(
        " ".join(b["string"] for b in sorted(line, key=lambda b: b["bbox"][0])) for line in lines
    )


def describe(record: dict) -> str:
    scene = ", ".join(f"{k}: {v}" for k, v in record.get("scene", {}).items())
    objects = ", ".join(dict.fromkeys(o["name"] for o in record.get("objects", [])))
    return "; ".join(part for part in (scene, f"objects: {objects}" if objects else "") if part)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--file", type=Path, help="use this image instead of taking a screenshot")
    ap.add_argument("--no-clipboard", action="store_true")
    ap.add_argument("--no-notify", action="store_true")
    ap.add_argument("--json", action="store_true", help="print the model's raw record")
    args = ap.parse_args()

    def notify(title: str, body: str = "") -> None:
        if not args.no_notify and shutil.which("notify-send"):
            subprocess.run(["notify-send", "-a", "shot2text", title, body], check=False)

    with tempfile.TemporaryDirectory(dir=os.environ.get("XDG_RUNTIME_DIR")) as tmp:
        shot = args.file.resolve() if args.file else Path(tmp) / "shot.png"
        if not args.file and not capture(shot):
            return 1  # cancelled, nothing to say
        try:
            record = infer(shot)
        except FileNotFoundError as e:
            notify("shot2text failed", f"container runtime not found: {e.filename}")
            print(f"container runtime not found: {e.filename}", file=sys.stderr)
            return 2
        except subprocess.CalledProcessError as e:
            notify("shot2text failed", e.stderr[-300:])
            print(e.stderr, file=sys.stderr)
            return 2

    if args.json:
        print(json.dumps(record, indent=1))
        return 0

    text, description = read_text(record), describe(record)
    print(f"--- text\n{text}\n--- description\n{description}")
    if not text:
        notify("No text found", description[:300])
    elif args.no_clipboard or copy_to_clipboard(text):
        notify("Text copied", text[:300])
    else:
        notify("Could not copy text", "No clipboard method worked; the text is on stdout")
        return 3
    return 0


if __name__ == "__main__":
    sys.exit(main())
