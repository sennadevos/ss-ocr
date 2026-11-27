//! Talking to the compositor: capturing outputs and showing the selection overlay.
//!
//! Needs `wlr-layer-shell`, `wlr-screencopy` and `viewporter`, which Hyprland, niri and sway
//! all have. The design is in `docs/overlay-design.md`.
//!
//! The overlay draws nothing itself. Each output gets a layer surface showing that output's
//! captured frame, and every dim, line and guide is a subsurface holding one pixel that the
//! compositor stretches. Moving the pointer only moves rectangles.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::time::Instant;

use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_keyboard::{self, WlKeyboard},
    wl_output::{self, WlOutput},
    wl_pointer::{self, WlPointer},
    wl_region::WlRegion,
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
    wl_touch::{self, WlTouch},
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, Flags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use crate::engine::Rgb;
use crate::geometry::{ByteOrder, Raw, Rect, Transform, logical_to_pixels};
use crate::select::{Paint, Phase, SLOTS, Selection, paint};

/// Linux input event codes.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const KEY_ESC: u32 = 1;

const PAINTS: [Paint; 5] = [Paint::Dim35, Paint::Dim55, Paint::White, Paint::Black75, Paint::White40];

/// One ARGB8888 pixel, premultiplied, as bytes in memory (blue, green, red, alpha).
const fn pixel(paint: Paint) -> [u8; 4] {
    match paint {
        Paint::Dim35 => [0, 0, 0, 0x59],
        Paint::Dim55 => [0, 0, 0, 0x8C],
        Paint::White => [0xFF, 0xFF, 0xFF, 0xFF],
        Paint::Black75 => [0, 0, 0, 0xBF],
        Paint::White40 => [0x66, 0x66, 0x66, 0x66],
    }
}

fn trace(message: impl FnOnce() -> String) {
    if std::env::var_os("SS_OCR_TRACE").is_some() {
        eprintln!("ss-ocr: {}", message());
    }
}

/// A captured output: the pixels live in `file`, and `buffer` is the same memory as the
/// compositor sees it, ready to be shown again.
struct Frame {
    file: File,
    buffer: WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
    y_invert: bool,
    millis: u128,
    /// The compositor has finished copying into it.
    ready: bool,
}

/// One rectangle of the overlay.
struct Patch {
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
}

#[derive(Default)]
struct Overlay {
    surface: Option<WlSurface>,
    layer: Option<ZwlrLayerSurfaceV1>,
    viewport: Option<WpViewport>,
    /// Logical size, known once the compositor has configured the surface.
    size: Option<(i32, i32)>,
    patches: Vec<Patch>,
    shown: [Option<Rect>; SLOTS],
    /// The parent surface has state waiting for a commit.
    dirty: bool,
}

struct Output {
    wl: WlOutput,
    name: String,
    /// The panel's mode, in its own orientation.
    mode: (i32, i32),
    transform: Transform,
    wanted: bool,
    request: Option<ZwlrScreencopyFrameV1>,
    spec: Option<(wl_shm::Format, u32, u32, u32)>,
    started: Option<Instant>,
    y_invert: bool,
    frame: Option<Frame>,
    failed: bool,
    overlay: Overlay,
}

impl Output {
    /// The transform that turns this output's frame upright. Frames come in the panel's
    /// orientation; should a compositor hand out one that is already upright, its size gives
    /// that away for the quarter turns, and then nothing is to be undone.
    fn frame_transform(&self) -> Transform {
        match &self.frame {
            Some(f)
                if self.transform.swaps_axes() && (f.width as i32, f.height as i32) == (self.mode.1, self.mode.0) =>
            {
                Transform::Normal
            }
            _ => self.transform,
        }
    }

    fn capture_done(&self) -> bool {
        !self.wanted || self.failed || self.frame.as_ref().is_some_and(|f| f.ready)
    }
}

#[derive(Default)]
struct App {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    shm: Option<WlShm>,
    viewporter: Option<WpViewporter>,
    layer_shell: Option<ZwlrLayerShellV1>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    cursor_shapes: Option<WpCursorShapeManagerV1>,
    seat: Option<WlSeat>,
    pointer: Option<WlPointer>,
    cursor: Option<WpCursorShapeDeviceV1>,
    keyboard: Option<WlKeyboard>,
    touch: Option<WlTouch>,
    outputs: Vec<Output>,
    /// One 1×1 buffer per colour, in the order of `PAINTS`.
    pixels: Vec<WlBuffer>,
    empty_region: Option<WlRegion>,
    selection: Selection,
    pointer_at: Option<(usize, i32, i32)>,
    finger: Option<i32>,
    closed: bool,
    error: Option<String>,
}

fn transform_of(value: WEnum<wl_output::Transform>) -> Transform {
    match value {
        WEnum::Value(wl_output::Transform::_90) => Transform::R90,
        WEnum::Value(wl_output::Transform::_180) => Transform::R180,
        WEnum::Value(wl_output::Transform::_270) => Transform::R270,
        WEnum::Value(wl_output::Transform::Flipped) => Transform::Flipped,
        WEnum::Value(wl_output::Transform::Flipped90) => Transform::Flipped90,
        WEnum::Value(wl_output::Transform::Flipped180) => Transform::Flipped180,
        WEnum::Value(wl_output::Transform::Flipped270) => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

fn wl_transform(value: Transform) -> wl_output::Transform {
    match value {
        Transform::Normal => wl_output::Transform::Normal,
        Transform::R90 => wl_output::Transform::_90,
        Transform::R180 => wl_output::Transform::_180,
        Transform::R270 => wl_output::Transform::_270,
        Transform::Flipped => wl_output::Transform::Flipped,
        Transform::Flipped90 => wl_output::Transform::Flipped90,
        Transform::Flipped180 => wl_output::Transform::Flipped180,
        Transform::Flipped270 => wl_output::Transform::Flipped270,
    }
}

fn byte_order(format: wl_shm::Format) -> Option<ByteOrder> {
    match format {
        wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888 => Some(ByteOrder::Bgrx),
        wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => Some(ByteOrder::Rgbx),
        _ => None,
    }
}

/// An anonymous file of `len` bytes to share with the compositor.
fn shared_file(len: u64) -> Result<File, String> {
    let fd = rustix::fs::memfd_create("ss-ocr", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(|e| format!("cannot create shared memory: {e}"))?;
    rustix::fs::ftruncate(&fd, len).map_err(|e| format!("cannot size shared memory: {e}"))?;
    Ok(File::from(fd))
}

impl Dispatch<WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => app.compositor = Some(registry.bind(name, version.min(4), qh, ())),
            "wl_subcompositor" => app.subcompositor = Some(registry.bind(name, 1, qh, ())),
            "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
            "wp_viewporter" => app.viewporter = Some(registry.bind(name, 1, qh, ())),
            "zwlr_layer_shell_v1" => app.layer_shell = Some(registry.bind(name, 1, qh, ())),
            "zwlr_screencopy_manager_v1" => app.screencopy = Some(registry.bind(name, version.min(3), qh, ())),
            "wp_cursor_shape_manager_v1" => app.cursor_shapes = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" if app.seat.is_none() => app.seat = Some(registry.bind(name, version.min(5), qh, ())),
            "wl_output" => {
                let index = app.outputs.len();
                app.outputs.push(Output {
                    wl: registry.bind(name, version.min(4), qh, index),
                    name: format!("output-{index}"),
                    mode: (0, 0),
                    transform: Transform::Normal,
                    wanted: false,
                    request: None,
                    spec: None,
                    started: None,
                    y_invert: false,
                    frame: None,
                    failed: false,
                    overlay: Overlay::default(),
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, usize> for App {
    fn event(
        app: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let output = &mut app.outputs[*index];
        match event {
            wl_output::Event::Geometry { transform, .. } => output.transform = transform_of(transform),
            wl_output::Event::Mode {
                flags, width, height, ..
            } => {
                if matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current)) {
                    output.mode = (width, height);
                }
            }
            wl_output::Event::Name { name } => output.name = name,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, usize> for App {
    fn event(
        app: &mut Self,
        request: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        index: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let WEnum::Value(format) = format {
                    app.outputs[*index].spec = Some((format, width, height, stride));
                }
                // Before version 3 there is no "that was all the buffer types" event.
                if request.version() < 3 {
                    app.start_copy(*index, request, qh);
                }
            }
            Event::BufferDone => app.start_copy(*index, request, qh),
            Event::Flags { flags } => {
                app.outputs[*index].y_invert = matches!(flags, WEnum::Value(f) if f.contains(Flags::YInvert));
            }
            Event::Ready { .. } => {
                let output = &mut app.outputs[*index];
                if let Some(frame) = &mut output.frame {
                    frame.ready = true;
                    frame.y_invert = output.y_invert;
                    frame.millis = output.started.map_or(0, |t| t.elapsed().as_millis());
                } else {
                    output.failed = true;
                }
                request.destroy();
                output.request = None;
            }
            Event::Failed => {
                let output = &mut app.outputs[*index];
                output.frame = None;
                output.failed = true;
                request.destroy();
                output.request = None;
            }
            _ => {}
        }
    }
}

impl App {
    /// The compositor said what buffer it wants; make one and ask for the copy.
    fn start_copy(&mut self, index: usize, request: &ZwlrScreencopyFrameV1, qh: &QueueHandle<Self>) {
        let output = &mut self.outputs[index];
        if output.frame.is_some() {
            return;
        }
        let made = (|| {
            let (format, width, height, stride) =
                output.spec.ok_or("the compositor offered no shared-memory buffer")?;
            let size = stride as u64 * height as u64;
            let pool_size = i32::try_from(size).map_err(|_| "the frame is too large")?;
            let file = shared_file(size)?;
            let shm = self.shm.as_ref().ok_or("no wl_shm")?;
            let pool = shm.create_pool(file.as_fd(), pool_size, qh, ());
            let buffer = pool.create_buffer(0, width as i32, height as i32, stride as i32, format, qh, ());
            pool.destroy();
            Ok::<_, String>(Frame {
                file,
                buffer,
                width,
                height,
                stride,
                format,
                y_invert: false,
                millis: 0,
                ready: false,
            })
        })();
        match made {
            Ok(frame) => {
                request.copy(&frame.buffer);
                output.frame = Some(frame);
            }
            Err(e) => {
                output.failed = true;
                self.error.get_or_insert(format!("capturing {}: {e}", output.name));
            }
        }
    }

    fn output_of(&self, surface: &WlSurface) -> Option<usize> {
        self.outputs
            .iter()
            .position(|o| o.overlay.surface.as_ref() == Some(surface))
    }

    /// Logical size of an output's overlay, or nothing useful before it is configured.
    fn size_of(&self, index: usize) -> (i32, i32) {
        self.outputs.get(index).and_then(|o| o.overlay.size).unwrap_or((0, 0))
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for App {
    fn event(
        app: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                let output = &mut app.outputs[*index];
                let transform = output.frame_transform();
                let (Some(surface), Some(viewport), Some(frame)) =
                    (&output.overlay.surface, &output.overlay.viewport, &output.frame)
                else {
                    return;
                };
                if width == 0 || height == 0 {
                    return;
                }
                // The frame is in physical pixels; stretched to the logical size it lands on
                // them one to one, whatever the scale.
                viewport.set_destination(width as i32, height as i32);
                surface.set_buffer_transform(wl_transform(transform));
                surface.attach(Some(&frame.buffer), 0, 0);
                surface.damage(0, 0, i32::MAX, i32::MAX);
                output.overlay.size = Some((width as i32, height as i32));
                output.overlay.dirty = true;
            }
            zwlr_layer_surface_v1::Event::Closed => app.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for App {
    fn event(app: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Pointer) && app.pointer.is_none() {
            let pointer = seat.get_pointer(qh, ());
            app.cursor = app
                .cursor_shapes
                .as_ref()
                .map(|shapes| shapes.get_pointer(&pointer, qh, ()));
            app.pointer = Some(pointer);
        }
        if capabilities.contains(wl_seat::Capability::Keyboard) && app.keyboard.is_none() {
            app.keyboard = Some(seat.get_keyboard(qh, ()));
        }
        if capabilities.contains(wl_seat::Capability::Touch) && app.touch.is_none() {
            app.touch = Some(seat.get_touch(qh, ()));
        }
    }
}

impl Dispatch<WlPointer, ()> for App {
    fn event(app: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                if let Some(cursor) = &app.cursor {
                    cursor.set_shape(serial, Shape::Crosshair);
                }
                let Some(index) = app.output_of(&surface) else { return };
                let (x, y) = (surface_x.round() as i32, surface_y.round() as i32);
                app.pointer_at = Some((index, x, y));
                app.selection.hover(index, x, y);
            }
            wl_pointer::Event::Leave { .. } => {
                // While a button is held the drag goes on; positions keep coming.
                if app.selection.dragging_on().is_none() {
                    app.pointer_at = None;
                    app.selection.leave();
                }
            }
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } => {
                let (x, y) = (surface_x.round() as i32, surface_y.round() as i32);
                if app.selection.dragging_on().is_some() {
                    app.selection.drag(x, y);
                } else if let Some((index, ..)) = app.pointer_at {
                    app.pointer_at = Some((index, x, y));
                    app.selection.hover(index, x, y);
                }
            }
            wl_pointer::Event::Button { button, state, .. } => {
                let pressed = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                match (button, pressed) {
                    (BTN_LEFT, true) => {
                        if let Some((index, x, y)) = app.pointer_at {
                            app.selection.press(index, x, y);
                        }
                    }
                    (BTN_LEFT, false) => {
                        if let Some(index) = app.selection.dragging_on() {
                            app.selection.release(app.size_of(index));
                        }
                    }
                    (BTN_RIGHT, true) => app.selection.cancel(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for App {
    fn event(app: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // The keymap's file descriptor arrives with the Keymap event and is closed when that
        // event is dropped here. Esc is matched on its key code, so no keymap is needed.
        if let wl_keyboard::Event::Key {
            key: KEY_ESC,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            app.selection.cancel();
        }
    }
}

impl Dispatch<WlTouch, ()> for App {
    fn event(app: &mut Self, _: &WlTouch, event: wl_touch::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_touch::Event::Down { surface, id, x, y, .. } if app.finger.is_none() => {
                if let Some(index) = app.output_of(&surface) {
                    app.finger = Some(id);
                    app.selection.leave();
                    app.selection.press(index, x.round() as i32, y.round() as i32);
                }
            }
            wl_touch::Event::Motion { id, x, y, .. } if app.finger == Some(id) => {
                app.selection.drag(x.round() as i32, y.round() as i32);
            }
            wl_touch::Event::Up { id, .. } if app.finger == Some(id) => {
                app.finger = None;
                if let Some(index) = app.selection.dragging_on() {
                    app.selection.release(app.size_of(index));
                }
            }
            wl_touch::Event::Cancel => {
                app.finger = None;
                app.selection.abort();
            }
            _ => {}
        }
    }
}

delegate_noop!(App: WlCompositor);
delegate_noop!(App: WlSubcompositor);
delegate_noop!(App: WlSubsurface);
delegate_noop!(App: WlRegion);
delegate_noop!(App: WlShmPool);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: ZwlrScreencopyManagerV1);
delegate_noop!(App: WpCursorShapeManagerV1);
delegate_noop!(App: WpCursorShapeDeviceV1);
delegate_noop!(App: ignore WlShm);
delegate_noop!(App: ignore WlBuffer);
delegate_noop!(App: ignore WlSurface);

struct Session {
    queue: EventQueue<App>,
    app: App,
}

impl Session {
    fn pump(&mut self) -> Result<(), String> {
        self.queue
            .blocking_dispatch(&mut self.app)
            .map(drop)
            .map_err(|e| format!("lost the connection to the compositor: {e}"))
    }

    fn roundtrip(&mut self) -> Result<(), String> {
        self.queue
            .roundtrip(&mut self.app)
            .map(drop)
            .map_err(|e| format!("lost the connection to the compositor: {e}"))
    }

    /// Connect and learn the globals and the outputs.
    fn open() -> Result<Self, String> {
        let connection =
            Connection::connect_to_env().map_err(|e| format!("cannot connect to a Wayland compositor: {e}"))?;
        let queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut session = Self {
            queue,
            app: App::default(),
        };
        session.roundtrip()?; // the globals
        session.roundtrip()?; // what the outputs and the seat say about themselves
        let app = &session.app;
        let missing: Vec<&str> = [
            ("wl_compositor", app.compositor.is_none()),
            ("wl_subcompositor", app.subcompositor.is_none()),
            ("wl_shm", app.shm.is_none()),
            ("wp_viewporter", app.viewporter.is_none()),
            ("zwlr_layer_shell_v1", app.layer_shell.is_none()),
            ("zwlr_screencopy_manager_v1", app.screencopy.is_none()),
        ]
        .into_iter()
        .filter_map(|(name, missing)| missing.then_some(name))
        .collect();
        if !missing.is_empty() {
            return Err(format!(
                "this compositor does not offer {}. ss-ocr needs wlr-layer-shell, wlr-screencopy and viewporter \
                 (Hyprland, niri and sway have them); --file still works",
                missing.join(", ")
            ));
        }
        if session.app.outputs.is_empty() {
            return Err("the compositor reports no outputs".into());
        }
        Ok(session)
    }

    /// Capture the outputs for which `want` says yes, and wait until each is in or has failed.
    fn capture(&mut self, want: impl Fn(&Output) -> bool) -> Result<(), String> {
        let qh = self.queue.handle();
        let screencopy = self.app.screencopy.clone().expect("checked in open");
        for (index, output) in self.app.outputs.iter_mut().enumerate() {
            output.wanted = want(output);
            if output.wanted {
                output.started = Some(Instant::now());
                output.request = Some(screencopy.capture_output(0, &output.wl, &qh, index));
            }
        }
        while !self.app.outputs.iter().all(Output::capture_done) {
            self.pump()?;
        }
        for output in self.app.outputs.iter().filter(|o| o.wanted) {
            match &output.frame {
                Some(f) => trace(|| {
                    format!(
                        "captured {} {}x{} {:?} transform {:?} in {} ms",
                        output.name, f.width, f.height, f.format, output.transform, f.millis
                    )
                }),
                None => trace(|| format!("capturing {} failed", output.name)),
            }
        }
        match self.app.error.take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Cut `rect`, in upright pixels, or everything, out of an output's frame.
    fn crop(&self, index: usize, rect: Option<Rect>) -> Result<Rgb, String> {
        let output = &self.app.outputs[index];
        let frame = output
            .frame
            .as_ref()
            .ok_or_else(|| format!("the compositor could not capture {}", output.name))?;
        let order = byte_order(frame.format).ok_or_else(|| {
            format!(
                "{} is captured as {:?}, a pixel format ss-ocr cannot read yet",
                output.name, frame.format
            )
        })?;
        let mut data = vec![0; frame.stride as usize * frame.height as usize];
        frame
            .file
            .read_exact_at(&mut data, 0)
            .map_err(|e| format!("cannot read the captured frame: {e}"))?;
        let raw = Raw {
            data: &data,
            width: frame.width,
            height: frame.height,
            stride: frame.stride,
            order,
            y_invert: frame.y_invert,
            transform: output.frame_transform(),
        };
        let (width, height) = raw.upright_size();
        raw.crop(rect.unwrap_or(Rect::new(0, 0, width as i32, height as i32)))
            .ok_or_else(|| format!("the region lies outside {} ({width}x{height} pixels)", output.name))
    }

    /// The buffers every rectangle of the overlay shares: one pixel per colour.
    fn make_pixels(&mut self) -> Result<(), String> {
        let qh = self.queue.handle();
        let file = shared_file(4 * PAINTS.len() as u64)?;
        for (i, paint) in PAINTS.into_iter().enumerate() {
            file.write_all_at(&pixel(paint), 4 * i as u64)
                .map_err(|e| format!("cannot write shared memory: {e}"))?;
        }
        let shm = self.app.shm.as_ref().expect("checked in open");
        let pool = shm.create_pool(file.as_fd(), 4 * PAINTS.len() as i32, &qh, ());
        self.app.pixels = (0..PAINTS.len() as i32)
            .map(|i| pool.create_buffer(4 * i, 1, 1, 4, wl_shm::Format::Argb8888, &qh, ()))
            .collect();
        pool.destroy();
        let region = self
            .app
            .compositor
            .as_ref()
            .expect("checked in open")
            .create_region(&qh, ());
        self.app.empty_region = Some(region);
        Ok(())
    }

    /// Put a layer surface, and its rectangles, on every output that was captured.
    fn show_overlay(&mut self) {
        let qh = self.queue.handle();
        let app = &mut self.app;
        let (compositor, subcompositor, viewporter, layer_shell) = (
            app.compositor.as_ref().expect("checked in open"),
            app.subcompositor.as_ref().expect("checked in open"),
            app.viewporter.as_ref().expect("checked in open"),
            app.layer_shell.as_ref().expect("checked in open"),
        );
        for (index, output) in app.outputs.iter_mut().enumerate().filter(|(_, o)| o.frame.is_some()) {
            let surface = compositor.create_surface(&qh, ());
            let layer =
                layer_shell.get_layer_surface(&surface, Some(&output.wl), Layer::Overlay, "ss-ocr".into(), &qh, index);
            layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            layer.set_exclusive_zone(-1); // over panels and bars too
            layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
            let viewport = viewporter.get_viewport(&surface, &qh, ());
            let patches = (0..SLOTS)
                .map(|_| {
                    let patch = compositor.create_surface(&qh, ());
                    // No input region: clicks fall through to the layer surface underneath.
                    patch.set_input_region(app.empty_region.as_ref());
                    let subsurface = subcompositor.get_subsurface(&patch, &surface, &qh, ());
                    let viewport = viewporter.get_viewport(&patch, &qh, ());
                    Patch {
                        surface: patch,
                        subsurface,
                        viewport,
                    }
                })
                .collect();
            surface.commit(); // the first commit carries no buffer; the compositor answers with a size
            output.overlay = Overlay {
                surface: Some(surface),
                layer: Some(layer),
                viewport: Some(viewport),
                patches,
                ..Overlay::default()
            };
        }
    }

    /// Move the rectangles to where the selection wants them. Returns whether every overlay
    /// has been configured and painted.
    fn repaint(&mut self) -> bool {
        let app = &mut self.app;
        let mut all = true;
        for (index, output) in app.outputs.iter_mut().enumerate() {
            let overlay = &mut output.overlay;
            let Some(surface) = &overlay.surface else { continue };
            let Some(size) = overlay.size else {
                all = false;
                continue;
            };
            let layout = app.selection.layout(index, size);
            for (slot, patch) in overlay.patches.iter().enumerate() {
                if layout[slot] == overlay.shown[slot] {
                    continue;
                }
                match layout[slot] {
                    Some(rect) => {
                        let buffer = PAINTS.iter().position(|p| *p == paint(slot)).map(|i| &app.pixels[i]);
                        patch.subsurface.set_position(rect.x, rect.y);
                        patch.viewport.set_destination(rect.w, rect.h);
                        patch.surface.attach(buffer, 0, 0);
                        patch.surface.damage(0, 0, i32::MAX, i32::MAX);
                    }
                    None => patch.surface.attach(None, 0, 0),
                }
                patch.surface.commit();
                overlay.shown[slot] = layout[slot];
                overlay.dirty = true;
            }
            // Subsurfaces are synchronised: their state lands with the parent's commit, so a
            // whole frame of the overlay changes at once.
            if std::mem::take(&mut overlay.dirty) {
                surface.commit();
            }
        }
        all
    }

    /// Take the overlay off the screen and wait until the compositor has done so.
    fn hide_overlay(&mut self) -> Result<(), String> {
        for output in &mut self.app.outputs {
            let overlay = std::mem::take(&mut output.overlay);
            for patch in overlay.patches {
                patch.viewport.destroy();
                patch.subsurface.destroy();
                patch.surface.destroy();
            }
            if let Some(viewport) = overlay.viewport {
                viewport.destroy();
            }
            if let Some(layer) = overlay.layer {
                layer.destroy();
            }
            if let Some(surface) = overlay.surface {
                surface.destroy();
            }
        }
        self.roundtrip()
    }
}

/// How one capture came back, for `--outputs`.
pub struct FrameReport {
    pub size: (u32, u32),
    pub format: String,
    /// Rows are stored bottom to top.
    pub y_invert: bool,
    /// Size once turned upright.
    pub upright: (u32, u32),
    pub millis: u128,
}

/// What the compositor says about an output and its capture, for `--outputs`.
pub struct OutputReport {
    pub name: String,
    pub mode: (i32, i32),
    pub transform: Transform,
    /// `None` if the capture failed.
    pub frame: Option<FrameReport>,
}

/// Capture every output once and describe what came back. Reads no pixels.
pub fn outputs() -> Result<Vec<OutputReport>, String> {
    let mut session = Session::open()?;
    session.capture(|_| true)?;
    Ok(session
        .app
        .outputs
        .iter()
        .map(|o| OutputReport {
            name: o.name.clone(),
            mode: o.mode,
            transform: o.transform,
            frame: o.frame.as_ref().map(|f| FrameReport {
                size: (f.width, f.height),
                format: format!("{:?}", f.format),
                y_invert: f.y_invert,
                upright: if o.frame_transform().swaps_axes() {
                    (f.height, f.width)
                } else {
                    (f.width, f.height)
                },
                millis: f.millis,
            }),
        })
        .collect())
}

/// Capture one output by name, without showing anything. `region` is in upright pixels of
/// that output; none means all of it.
pub fn capture_region(name: &str, region: Option<Rect>) -> Result<Rgb, String> {
    let mut session = Session::open()?;
    let Some(index) = session.app.outputs.iter().position(|o| o.name == name) else {
        let names: Vec<&str> = session.app.outputs.iter().map(|o| o.name.as_str()).collect();
        return Err(format!("no output named {name}; there are: {}", names.join(", ")));
    };
    session.capture(|o| o.name == name)?;
    session.crop(index, region)
}

/// Freeze the screen, let the user drag a rectangle, and return its pixels.
/// `Ok(None)` when the user cancels.
pub fn select() -> Result<Option<Rgb>, String> {
    let mut session = Session::open()?;
    session.capture(|_| true)?;
    if session.app.outputs.iter().all(|o| o.frame.is_none()) {
        return Err("the compositor could not capture any output".into());
    }
    session.make_pixels()?;
    session.show_overlay();
    let mut announced = false;
    while !session.app.selection.finished() && !session.app.closed {
        session.pump()?;
        if session.repaint() && !announced {
            announced = true;
            // After a round trip the compositor has seen every commit above.
            session.roundtrip()?;
            trace(|| "overlay ready".into());
        }
    }
    let phase = session.app.selection.phase;
    let size = match phase {
        Phase::Done { output, .. } => session.app.size_of(output),
        _ => (0, 0),
    };
    session.hide_overlay()?; // the screen is live again before the model starts
    let Phase::Done { output, rect } = phase else {
        trace(|| "cancelled".into());
        return Ok(None);
    };
    let chosen = &session.app.outputs[output];
    let frame = chosen
        .frame
        .as_ref()
        .expect("an overlay only exists on a captured output");
    let upright = if chosen.frame_transform().swaps_axes() {
        (frame.height, frame.width)
    } else {
        (frame.width, frame.height)
    };
    let pixels = logical_to_pixels(rect, size, upright);
    trace(|| format!("selected {rect:?} of {size:?} on {}, pixels {pixels:?}", chosen.name));
    let pixels = pixels.ok_or("the selection is empty")?;
    session.crop(output, Some(pixels)).map(Some)
}
