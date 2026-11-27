#!/usr/bin/env python3
"""Select a region, read it with a local vision model, put the text on the clipboard.

Host side of the PoC, standard library only. Bind it to a key in niri.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

IMAGE = "screenshot-to-text-poc"


def capture(path: Path) -> bool:
    """Select a region with slurp and grab it with grim. False if cancelled (Esc).

    Not niri's own screenshot UI: that always copies the picture to the clipboard
    and gives no signal when it is cancelled.
    """
    region = subprocess.run(["slurp"], capture_output=True, text=True)
    if region.returncode != 0:
        return False
    subprocess.run(["grim", "-g", region.stdout.strip(), str(path)], check=True)
    return True


def infer(path: Path) -> dict:
    out = subprocess.run(
        ["podman", "run", "--rm", "--network=none", "--security-opt", "label=disable",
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
        if not args.no_notify:
            subprocess.run(["notify-send", "-a", "shot2text", title, body], check=False)

    with tempfile.TemporaryDirectory(dir=os.environ.get("XDG_RUNTIME_DIR")) as tmp:
        shot = args.file.resolve() if args.file else Path(tmp) / "shot.png"
        if not args.file and not capture(shot):
            return 1  # cancelled, nothing to say
        try:
            record = infer(shot)
        except subprocess.CalledProcessError as e:
            notify("shot2text failed", e.stderr[-300:])
            print(e.stderr, file=sys.stderr)
            return 2

    if args.json:
        print(json.dumps(record, indent=1))
        return 0

    text, description = read_text(record), describe(record)
    print(f"--- text\n{text}\n--- description\n{description}")
    if text and not args.no_clipboard:
        subprocess.run(["wl-copy"], input=text, text=True, check=True)
    notify("Text copied" if text else "No text found", (text or description)[:300])
    return 0


if __name__ == "__main__":
    sys.exit(main())
