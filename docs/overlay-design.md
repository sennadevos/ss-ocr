# Built-in capture and selection overlay

Status: built and released in 0.4.0 (2026-11-27), for Hyprland, niri and sway only. The rest of this file is the proposal as it was written, for every Wayland compositor; "As built" below says what was done, what was dropped and what was found. The look is in `docs/overlay-mockup.html` (open it in a browser; the top frame is interactive).

## As built

Decided by the owner: Hyprland, niri and sway only. So there is one capture backend, `wlr-screencopy`, and one kind of surface, layer-shell. The `ext-image-copy-capture` backend, the portal path for KDE and GNOME, the fullscreen-window fallback and phase 7 were not built. The `wayland-client` crates were used; a selection stays on one output; the binary was renamed.

What matches the proposal: the flow, drawing with one-pixel subsurfaces only, the look, the coordinate handling, pointer, touch, Esc and right click, the non-interactive capture, the split into pure modules and Wayland code.

What differs:

- All Wayland code is in one file, `src/wayland.rs`, not a directory.
- `--region` is in the output's pixels, not logical coordinates. That needs no extra protocol and is exact.
- `--outputs` was added. It answers the spike's questions without reading a pixel.
- Without `wp_cursor_shape` the cursor is left as it is; hiding it and using the guides was not built, since all three compositors have the protocol in current versions (sway 1.7 in CI does not, and works).
- The tests compare pixels, not text: a selection must equal the sample, or a direct capture of the same rectangle. What the model makes of a crop is tested once, separately.

What was found:

- **niri** (real session, four outputs): frames are XRGB8888, the rotated output's frame is in panel orientation with transform 270, and all four are captured in about 45 ms together. No per-output staggering is needed.
- **Transforms**: a frame is the upright picture with the output's transform applied, on sway and on niri alike, so showing it back takes `set_buffer_transform` with the same value and cropping takes the inverse. The mapping in `src/geometry.rs` is checked on sway for all eight values. sway's own config counts the other way round (its "90" is the protocol's 270); only the protocol's value matters. niri's nested output reports flipped-180 and is handled by the same code.
- **Software cursors**: a headless compositor draws its cursor into the frame, so the capture contains it even when asked to leave it out. The tests park the pointer in a corner.
- **sway refuses to run as root**, which is what a CI container is. The tests start it as "nobody".
- **Tight selections read badly.** Mirage returns a wide, short crop of a line or two as overlapping fragments, at any resolution. A margin around the crop fixes it; see `pad_for_model` in `src/image.rs` and the README. This was not in the proposal and is the main thing learned.
- **Capture must be awaited.** The frame is only filled once the compositor says ready; reading it earlier gives black. Obvious in hindsight, and the reason the first end-to-end runs saw nothing.

Tested: sway 1.7 in CI on every push; niri 26.04 nested in a headless sway in a container, by hand; capture only on the real niri session. Not run: Hyprland, and the overlay on a real multi-output session.

## Goal

Drop grim and slurp. One keypress freezes every output, you drag a rectangle, the text lands on the clipboard. Capture and selection happen inside the binary, so the install is still one file with no runtime tools.

Freezing is new behaviour, not just a port: today the screen keeps changing while slurp is up, and what grim grabs afterwards can differ from what you selected.

## Scope

Linux and Wayland, nothing else. No Windows, no macOS, no X11, now or later. The target is Wayland as a whole, not niri: every compositor that gives a client some way to read the screen. Consequences outside the overlay: the `xclip` and `xsel` clipboard fallbacks go.

## What we know

### Compositors

From the protocol lists wayland.app publishes per compositor (its data repository, read on 2026-11-27; the version is the one that list was taken from). niri was also checked directly on the development machine and matches.

| Compositor | layer-shell | ext-image-copy-capture | wlr-screencopy | cursor-shape | data-control (clipboard) |
|---|---|---|---|---|---|
| COSMIC 1.11.0 | yes | yes | no | yes | yes |
| Hyprland 0.57.2 | yes | yes | yes | yes | yes |
| Jay 1.14.0 | yes | yes | yes | yes | yes |
| labwc 0.20.2 | yes | yes | yes | yes | yes |
| Mir 2.26 | yes | yes | yes | no | yes |
| niri 26.04 | yes | no | yes | yes | yes |
| Phoc 0.55 | yes | yes | yes | yes | yes |
| river 0.5.0 | yes | yes | yes | yes | yes |
| sway 1.11 | yes | yes | yes | yes | yes |
| Wayfire 0.9.0 | yes | no | yes | no | yes |
| KWin 6.7 (KDE) | yes | no | no | yes | yes |
| Mutter 51 (GNOME) | no | no | no | yes | no |
| Weston 15.0.1 | no | no | no | no | no |

`wp_viewporter`, `wl_subcompositor` and `xdg_wm_base` are on all of them. `wp_single_pixel_buffer` is missing on niri and Mir, so the one-pixel rectangles use ordinary shared-memory buffers everywhere.

What the table means:

- **Ten compositors** have layer-shell and at least one capture protocol. Two capture backends cover them: `ext-image-copy-capture-v1` (the standard, and the only one on COSMIC) and `wlr-screencopy` (the only one on niri and Wayfire).
- **KWin and Mutter** offer a client no capture protocol at all. The way in is the desktop portal: `org.freedesktop.portal.Screenshot` over D-Bus, which returns the URI of an image file. Version 3 of that interface has a `target` option: the whole screen, or an area the user picks in the desktop's own picker.
- **Mutter** also has no layer-shell, so the overlay there is one fullscreen `xdg_toplevel` per output.
- **Weston** has no capture route we found. It gets a clear error.

### The development machine

Four outputs, scales 1, 1, 1.4 and 1.45, one output rotated 270°. Fractional scale and rotation are not edge cases here.

### Not yet known

The niri spike (phase 0) answers:

- which pixel formats niri hands out for screencopy;
- whether the frame of the rotated output arrives upright or in panel orientation;
- how long capturing four outputs takes.

The portal spike (phase 7) answers, on real GNOME and KDE, which are not on the development machine:

- whether a whole-screen portal screenshot is one image of all outputs, and at which scale when outputs differ;
- whether it asks for permission every time, once, or never;
- whether fullscreen windows on Mutter appear without an animation and take the keyboard;
- whether either can run headless in CI.

## Flow

1. Connect, bind globals, pick a capture backend: `ext-image-copy-capture`, else `wlr-screencopy`, else the portal. `SS_OCR_CAPTURE=ext|wlr|portal` forces one, for testing.
2. Capture every output, cursor excluded. All outputs, because the selection can start on any of them.
3. Put one surface on each output showing that output's own captured frame: a layer-shell surface (overlay layer, anchored to all edges, exclusive keyboard focus), or a fullscreen `xdg_toplevel` where layer-shell is missing. The screen now looks frozen.
4. The user drags a rectangle with mouse or finger. Esc or right click cancels (exit 1, as today).
5. On release: remove the overlay at once, so the screen is live again before the model starts. Crop the selection out of the captured frame, upright, in physical pixels.
6. Hand the pixels straight to the engine. No PNG, no temporary file. Clipboard and notification as today.

`--file` stays, for PNGs.

## Design

### How it looks

See the mock-up. In words:

- **Triggered**: every output is frozen and dimmed with black at 35%. On the output under the pointer, 1 px guides at 40% white run the full width and height through the pointer. The cursor is a crosshair.
- **Dragging**: the selection shows the screenshot untouched, the rest of that output dims to 55%. Around the selection: a 1 px white line with a 1 px black line (75%) outside it, so it reads on light and dark; and 14 px white corner brackets, 3 px thick, so a small selection stays findable. All of it sits outside the selection: the pixels inside are exactly the pixels that get read.
- **Other outputs** stay dimmed, without guides.
- **Touch**: the same, without guides or cursor.
- **Released**: the overlay is gone in the same frame. No animation.
- **Not there**: size label, hint text, rounded corners. The overlay has no font and no renderer.

### Drawing without drawing

The overlay does no per-frame pixel work.

- The surface shows the captured frame, untouched. `wp_viewport` sets its destination to the surface's logical size, so the frame maps one to one onto physical pixels at any scale, fractional included. The scale never has to be asked for: it is frame size divided by the logical size the compositor sends in the configure event.
- Every other part is a subsurface holding one pixel of one colour, stretched by `wp_viewport`: four dim rectangles, the two outlines (four sides each), the corner brackets, two guides. About thirty tiny subsurfaces on the active output, one on each of the others.
- A pointer move repositions rectangles and commits. The screenshot is never copied or resampled, memory is one frame per output, and there is no rendering library.

### Coordinates

- Pointer and touch positions arrive in logical coordinates with 1/256 precision. The selection is kept in logical coordinates for the rectangles and converted to the frame's pixels for the crop: multiply by the scale, round outward, clamp to the frame.
- A selection belongs to the output where the drag started and is clamped to it. No selections across outputs: that would mean stitching frames of different scales.
- If a rotated output's frame arrives in panel orientation, the surface gets the matching buffer transform for display, and the crop is rotated upright before the model sees it. Sideways text would simply not be read.
- A release closer than a few pixels to the press counts as a cancel, not a 1×1 selection.

This is pure arithmetic and gets its own module with unit tests: every transform, both fractional scales, clamping, the y-inverted flag screencopy can set.

### Input

- `wl_pointer`: left press starts, motion updates, release finishes. Right click cancels.
- Cursor: a crosshair through `wp_cursor_shape`. Where that is missing (Mir, Wayfire), the pointer is hidden and the guides are the crosshair; no cursor theme loading.
- `wl_touch`: down, motion, up, same state machine.
- `wl_keyboard`: Esc cancels. It is matched on the raw key code, so no xkbcommon. Known limit: a layout that maps another key to Escape (caps:escape) is not honoured; right click still cancels.
- Later: Enter or a click without drag for "the whole output", tablet input.

### Capture backends

One trait, three implementations, each returning per output: pixels, size, format, transform.

- **`wlr-screencopy`**: one `capture_output` per output into a memfd-backed `wl_shm` buffer of the size and format the compositor announces.
- **`ext-image-copy-capture-v1`** with `ext-output-image-capture-source`: the same idea through a session per output.
- **Portal**: one D-Bus call, an image file back, decoded with the PNG decoder we already have, then split per output. The split depends on what the portal spike finds. If a whole-screen image cannot be mapped onto outputs reliably, the fallback on that desktop is the portal's own area picker, and our overlay is not shown there.

Pixels are read back with ordinary file reads on the memfd, and the one-pixel buffers are written the same way. No mmap, so no new unsafe code. Formats: the four 8-bit orders (XRGB, ARGB, XBGR, ABGR) converted to RGB; anything else is an error that names the format, until a spike says we need more.

### Clipboard

Data-control exists everywhere in the table except Mutter and Weston, so `src/wlclip.rs` keeps working. On Mutter the core protocol needs an input serial and a focused surface, which the overlay has at release but not 1.3 s later when the text is known. To be worked out in phase 7; until then `wl-copy` stays as the fallback there.

### Wayland and D-Bus client code

Recommended: the `wayland-client`, `wayland-protocols` and `wayland-protocols-wlr` crates (0.31.15, 0.32.13, 0.3.12 at the time of writing), from the Smithay project. They generate typed bindings from the protocol XML and by default speak the wire protocol in pure Rust, so the binary still links nothing new at run time.

The alternative is extending the hand-written wire code in `src/wlclip.rs`. That worked for the clipboard: 4 interfaces, about 10 messages. With three surface and capture paths this is about 30 interfaces, with opcodes written as bare numbers that no compiler checks, and fd passing in both directions. A wrong opcode there shows up as a protocol error on someone else's compositor.

For the portal: `zbus` (6.5.0 at the time of writing), pure Rust. Its effect on binary size and build time is unmeasured; if it is heavy it goes behind a cargo feature that is on by default.

### Where the code goes

- `src/geometry.rs`: rectangles, scale, transforms, crop to RGB. Pure, unit-tested.
- `src/select.rs`: the selection state machine (idle, dragging, done, cancelled) fed by abstract input events, and the layout of every rectangle for a given state. Pure, unit-tested.
- `src/wayland/capture/{wlr,ext,portal}.rs`: the backends.
- `src/wayland/overlay.rs`: surfaces (layer-shell or fullscreen), subsurfaces, input dispatch.
- `src/main.rs`: loses `capture()`, `TempDir` and the slurp and grim calls; gains the new flow and a non-interactive capture for testing (below).

## Testing

The overlay takes over every screen and the keyboard, so an agent must not run it on the user's session without being told to. The plan is built around that.

- **Unit tests** for geometry, the state machine and the rectangle layout. Most of the bugs live there.
- **Non-interactive capture**: `--output NAME --region X,Y,WxH`, with `--save shot.png` to look at the result. This exercises capture, formats, rotation and cropping on the real compositor, shows nothing on screen and takes no focus. It does read real screen contents, so it needs the user's go-ahead each session, and the files stay in the scratch directory and are deleted afterwards.
- **Headless end to end, in CI**: sway on its headless backend in the build container, the sample image as wallpaper, the binary started, a drag injected through `zwlr_virtual_pointer_v1`, and the text checked with the same tolerance as `tests/sample.rs`. sway has both capture protocols, so the test runs once per backend. This is the least certain part of the plan.
- **By hand, by the user**, on the four-output niri machine, with a short checklist: each output, the rotated one, both fractional scales, touch, Esc, right click, a drag that leaves the output.

What "supported" will mean in the README, per compositor: **tested** (niri by hand, sway in CI), **expected** (has the protocols, nobody ran it), **unsupported** (no capture route). No compositor is called supported on the strength of the table alone.

## Phases

0. **Spike on niri** (throwaway code, findings written into this file): capture all outputs; record formats, orientation of the rotated output, timing.
1. **Capture with `wlr-screencopy`**: the `wayland` and `geometry` modules, the non-interactive capture flags, pixels straight to the engine. grim is gone; slurp still does the selection.
2. **Overlay on layer-shell**: surfaces, dim rectangles, pointer and Esc. slurp is gone.
3. **The full look and input**: outlines, corners, guides, crosshair, touch, right click, cancel on tiny drags.
4. **Headless end-to-end test in CI** on sway.
5. **`ext-image-copy-capture` backend**, tested in the same CI job.
6. **Release 0.4.0**: README with the per-compositor status, `AGENTS.md`, the rename of the binary to `ss-ocr`, removal of the `xclip` and `xsel` fallbacks.
7. **KDE and GNOME**: portal spike on real desktops, then the portal backend, fullscreen-window surfaces, the Mutter clipboard. Release 0.5.0.

Each phase ends green in CI and is pushed. Nothing is released before phase 6, because the version does not change before then.

## Risks

- **Rotation and fractional scale**: the likeliest place for an off-by-one or a sideways crop. Contained by the geometry tests and the hand check on this machine.
- **Capture latency**: four outputs before anything appears. If the spike shows a visible delay, show the overlay per output as its frame arrives.
- **The portal path** is the least known: undocumented image layout, permission prompts, no test machine. It is last for that reason and may end as "the desktop's own picker" on one or both desktops.
- **Headless test**: sway in a container with an injected pointer may be fiddly. If it costs more than it gives, the fallback is the non-interactive capture test in CI plus the hand checklist.
- **Compositors nobody ran**: eight of the ten in the first group stay "expected" until someone tries them.

## Decisions needed

1. **Wayland crates or hand-written wire code.** Recommended: the crates.
2. **KDE and GNOME after 0.4.0, not in it.** Recommended: yes; they need a different capture path and machines we do not have.
3. **Selections within one output only.** Recommended: yes. Every output is frozen and selectable; a single selection does not span two.
4. **The rename to `ss-ocr`** in 0.4.0. Recommended: yes, key bindings change once instead of twice.
5. **Permission for the phase 0 spike** to capture the real screens.
6. **The look** in `docs/overlay-mockup.html`: dim levels, outline, corners, guides.
