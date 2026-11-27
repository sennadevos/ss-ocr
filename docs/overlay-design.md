# Built-in capture and selection overlay

Status: proposed on 2026-11-27, not implemented. Open decisions are at the end.

## Goal

Drop grim and slurp. One keypress freezes the screen, you drag a rectangle, the text lands on the clipboard. Capture and selection happen inside the binary, over the Wayland connection, so the install is still one file with no runtime tools.

Freezing is new behaviour, not just a port: today the screen keeps changing while slurp is up, and what grim grabs afterwards can differ from what you selected.

## What we know

Measured on the development machine (niri 26.04):

- niri advertises everything the design needs: `zwlr_layer_shell_v1` v5, `zwlr_screencopy_manager_v1` v3, `wp_viewporter`, `wl_subcompositor`, `wl_shm`, `wl_seat` v9, `wp_cursor_shape_manager_v1` v2.
- niri does not advertise `ext_image_copy_capture_manager_v1`, so wlr-screencopy is the capture protocol to build on.
- The machine is a hard test rig: four outputs, scales 1, 1, 1.4 and 1.45, and one output rotated 270°. Fractional scale and rotation are not edge cases here.

Not yet known, and the spike in phase 0 answers them:

- Which pixel formats niri hands out for screencopy.
- Whether the frame of the rotated output arrives upright or in panel orientation.
- How long capturing all four outputs takes.

## Flow

1. Connect, bind globals. If layer-shell, screencopy or viewporter is missing, stop with a message naming the missing protocol (exit 2).
2. Capture every output with wlr-screencopy into shared-memory buffers, cursor excluded. All outputs, because the selection can start on any of them.
3. Put one layer-shell surface on each output (overlay layer, anchored to all edges, exclusive keyboard focus) showing that output's own captured frame. The screen now looks frozen.
4. The user drags a rectangle with mouse or finger. Esc or right click cancels (exit 1, as today).
5. On release: remove the overlay at once, so the screen is live again before the model starts. Crop the selection out of the captured frame, upright, in physical pixels.
6. Hand the pixels straight to the engine. No PNG, no temporary file. Clipboard and notification as today.

`--file` stays, for PNGs.

## Design

### Drawing without drawing

The overlay does no per-frame pixel work.

- The layer surface shows the captured frame, untouched. `wp_viewport` sets its destination to the surface's logical size, so the frame maps one to one onto physical pixels at any scale, fractional included. The scale never has to be asked for: it is frame size divided by the logical size the compositor sends in the layer surface's configure event.
- Dimming is four subsurfaces around the selection, each a single half-transparent black pixel stretched by `wp_viewport`. The border is four more, one opaque pixel each. Before a drag starts, one rectangle dims the whole output.
- A pointer move therefore only repositions eight rectangles and commits. The screenshot is never copied or resampled, memory is one frame per output, and there is no rendering library and no font.

Consequence: no size label next to the selection, since there is no text rendering. Acceptable for a first version.

### Coordinates

- Pointer and touch positions arrive in logical coordinates with 1/256 precision. The selection is kept in logical coordinates for the rectangles and converted to the frame's pixels for the crop: multiply by the scale, round outward, clamp to the frame.
- A selection belongs to the output where the drag started and is clamped to it. No selections across outputs: that would mean stitching frames of different scales.
- If the rotated output's frame arrives in panel orientation, the surface gets the matching buffer transform for display, and the crop is rotated upright before the model sees it. Sideways text would simply not be read.
- A release closer than a few pixels to the press counts as a cancel, not a 1×1 selection.

This is pure arithmetic and gets its own module with unit tests: every transform, both fractional scales, clamping, the y-inverted flag screencopy can set.

### Input

- `wl_pointer`: left press starts, motion updates, release finishes. Right click cancels. The cursor becomes a crosshair through `wp_cursor_shape`; without that protocol it stays as it is.
- `wl_touch`: down, motion, up, same state machine. One of the outputs is a touchscreen.
- `wl_keyboard`: Esc cancels. It is matched on the raw key code, so no xkbcommon. Known limit: a layout that maps another key to Escape (caps:escape) is not honoured; right click still cancels.
- Later: Enter or a click without drag for "the whole output", tablet input.

### Capture

- One `capture_output` per output, into a memfd-backed `wl_shm` buffer of the size and format the compositor announces.
- The pixels are read back with ordinary file reads on the memfd, and the one-pixel buffers are written the same way. No mmap, so no new unsafe code.
- Formats: the four 8-bit orders (XRGB, ARGB, XBGR, ABGR) converted to RGB; anything else is an error that names the format, until the spike says we need more.
- Second backend later: `ext-image-copy-capture-v1`, for compositors that have it and not wlr-screencopy.

### Wayland client code

Recommended: the `wayland-client`, `wayland-protocols` and `wayland-protocols-wlr` crates (0.31.15, 0.32.13, 0.3.12 at the time of writing), from the Smithay project. They generate typed bindings from the protocol XML and by default speak the wire protocol in pure Rust, so the binary still links nothing new at run time.

The alternative is extending the hand-written wire code in `src/wlclip.rs`. That worked for the clipboard: 4 interfaces, about 10 messages. The overlay needs about 20 interfaces and 60 messages, with opcodes written as bare numbers that no compiler checks, and fd passing in both directions. A wrong opcode there shows up as a protocol error on someone else's compositor.

If we take the crates, `wlclip.rs` can move onto them afterwards and its wire code can go. Not part of this work.

### Where the code goes

- `src/geometry.rs`: rectangles, scale, transforms, crop to RGB. Pure, unit-tested.
- `src/select.rs`: the selection state machine (idle, dragging, done, cancelled) fed by abstract input events. Pure, unit-tested.
- `src/wayland/capture.rs`: screencopy, frames, format conversion.
- `src/wayland/overlay.rs`: layer surfaces, the dim and border rectangles, input dispatch.
- `src/main.rs`: loses `capture()`, `TempDir` and the slurp and grim calls; gains the new flow and a non-interactive capture for testing (below).

### Compatibility

Expected to work wherever layer-shell, wlr-screencopy and viewporter exist: niri, and by their documentation sway, Hyprland, river and labwc, none of them tested. GNOME has neither layer-shell nor screencopy; it would need the desktop portal's screenshot call over D-Bus, which is a different feature and out of scope. KDE is unchecked.

## Testing

The overlay takes over every screen and the keyboard, so an agent must not run it on the user's session without being told to. The plan is built around that.

- **Unit tests** for geometry and the state machine. Most of the bugs live there.
- **Non-interactive capture**: `--output NAME --region X,Y,WxH`, with `--save shot.png` to look at the result. This exercises screencopy, formats, rotation and cropping on the real compositor, shows nothing on screen and takes no focus. It does read real screen contents, so it needs the user's go-ahead each session, the files stay in the scratch directory and are deleted afterwards.
- **Headless end to end, in CI**: sway on its headless backend in the build container, the sample image as wallpaper, `ss-ocr` started, a drag injected through `zwlr_virtual_pointer_v1`, and the text checked with the same tolerance as `tests/sample.rs`. This is the only automated proof that the overlay itself works. It is the least certain part of the plan and is a phase of its own.
- **By hand, by the user**, on the four-output machine, with a short checklist: each output, the rotated one, both fractional scales, touch, Esc, right click, a drag that leaves the output.

## Phases

0. **Spike** (throwaway code, findings written into this file): capture all outputs on niri; record formats, orientation of the rotated output, and timing.
1. **Capture in-process**: `wayland` and `geometry` modules, the non-interactive capture flags, pixels straight to the engine. grim is gone; slurp still does the selection.
2. **Overlay**: layer surfaces, rectangles, pointer and Esc. slurp is gone.
3. **Touch, crosshair cursor, right click, cancel on tiny drags.**
4. **Headless end-to-end test in CI.**
5. **Docs and release**: README, `AGENTS.md`, the rename of the binary to `ss-ocr`, version 0.4.0.

Each phase ends green in CI and is pushed. Nothing is released until phase 5, because the version does not change before then.

## Risks

- **Rotation and fractional scale**: the likeliest place for an off-by-one or a sideways crop. Contained by the geometry tests and the hand check on this machine.
- **Capture latency**: four outputs before anything appears. If the spike shows a visible delay, show the overlay per output as its frame arrives.
- **Headless test**: sway in a container with an injected pointer may be fiddly. If it costs more than it gives, the fallback is the non-interactive capture test in CI plus the hand checklist.
- **Compositor differences**: only niri is in reach. Other compositors stay "expected, untested" in the README until someone runs it there.

## Decisions needed

1. **Wayland crates or hand-written wire code.** Recommended: the crates.
2. **Compositors without the protocols**: a clear error, or keep slurp and grim as a fallback. Recommended: a clear error, with `--file` still working.
3. **Selections within one output only.** Recommended: yes.
4. **The rename to `ss-ocr`** in the same release. Recommended: yes, key bindings change once instead of twice.
5. **Permission for the phase 0 spike** to capture the real screens.
