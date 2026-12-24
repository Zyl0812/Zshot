//! Windows and drawing with DirectComposition and Direct2D. Implemented in
//! `native/render_dcomp.cpp`.
//!
//! A frame is described by a [`DrawList`] and handed to the native side in one call.

use std::ptr;
use std::rc::Rc;

use crate::capture::Frame;
use crate::editor::raster::CoverageRun;
use crate::geom::{IRect, Point, Rect};
use crate::image::Image;
use crate::platform::read_list;

type Handle = u64;

#[repr(C)]
#[derive(Clone, Copy)]
struct RawEvent {
    window_kind: u32,
    kind: u32,
    window: Handle,
    x: f32,
    y: f32,
    button: u32,
    modifiers: u32,
    data1: i64,
    data2: i64,
}

#[repr(C)]
struct MoveItem {
    window: Handle,
    rect: IRect,
    flags: u32,
    pad: u32,
}

#[repr(C)]
struct MenuItem {
    id: u32,
    flags: u32,
    label_offset: u32,
    label_len: u32,
}

#[repr(C)]
struct TextMetrics {
    width: f32,
    height: f32,
    line_height: f32,
    pad: f32,
}

/// Matches `ZshotDrawCmd`. What `p` holds depends on `op`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Command {
    op: u32,
    flags: u32,
    color: u32,
    aux: [u32; 3],
    rect: [f32; 4],
    p: [f32; 4],
}

unsafe extern "C" {
    fn zshot_ren_init(device: u64) -> Handle;
    fn zshot_ren_shutdown(ren: Handle);
    fn zshot_ren_poll_events(ren: Handle, wait_ms: u32, out: *mut RawEvent, cap: usize) -> u64;
    fn zshot_ren_ime_preedit(ren: Handle, out: *mut u8, cap: usize) -> u64;
    fn zshot_ren_ime_commit(ren: Handle, out: *mut u8, cap: usize) -> u64;

    fn zshot_ren_overlay_create(ren: Handle) -> Handle;
    fn zshot_ren_overlay_show_freeze(
        ren: Handle,
        window: Handle,
        texture: u64,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> i32;
    fn zshot_ren_overlay_hide(ren: Handle, window: Handle);
    fn zshot_ren_overlay_is_visible(window: Handle) -> i32;
    fn zshot_ren_overlay_exclude_from_capture(window: Handle);
    fn zshot_ren_overlay_set_cutout(
        window: Handle,
        hole_x: i32,
        hole_y: i32,
        hole_w: i32,
        hole_h: i32,
        keep_x: i32,
        keep_y: i32,
        keep_w: i32,
        keep_h: i32,
    );
    fn zshot_ren_pin_create(
        ren: Handle,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        no_activate: i32,
    ) -> Handle;
    fn zshot_ren_pin_get_rect(
        window: Handle,
        x: *mut i32,
        y: *mut i32,
        w: *mut i32,
        h: *mut i32,
    ) -> i32;
    fn zshot_ren_pin_defer_pos(items: *const MoveItem, count: usize) -> i32;
    fn zshot_ren_settings_open(ren: Handle, w: i32, h: i32, min_w: i32, min_h: i32) -> Handle;
    fn zshot_ren_settings_focus(window: Handle);

    fn zshot_ren_win_destroy(ren: Handle, window: Handle);
    fn zshot_ren_win_hwnd(window: Handle) -> u64;
    fn zshot_ren_win_set_cursor(window: Handle, cursor: Cursor);
    fn zshot_ren_win_set_ime_pos(window: Handle, x: i32, y: i32);
    fn zshot_ren_win_dpi_scale(window: Handle) -> f32;
    fn zshot_ren_win_set_timer(window: Handle, id: u32, interval_ms: u32) -> i32;
    fn zshot_ren_win_kill_timer(window: Handle, id: u32);
    fn zshot_ren_show_popup_menu(
        window: Handle,
        x: i32,
        y: i32,
        items: *const MenuItem,
        count: usize,
        labels: *const u8,
        labels_len: usize,
    ) -> u32;
    fn zshot_ren_present(
        ren: Handle,
        window: Handle,
        commands: *const Command,
        command_count: usize,
        text: *const u8,
        text_len: usize,
        runs: *const CoverageRun,
        run_count: usize,
        wait_and_signal: i32,
    ) -> i32;

    fn zshot_ren_upload_image(
        ren: Handle,
        id: u32,
        bgra: *const u8,
        len: usize,
        w: u32,
        h: u32,
    ) -> u32;
    fn zshot_ren_release_image(ren: Handle, id: u32);
    fn zshot_ren_measure_text(
        ren: Handle,
        text: *const u8,
        len: usize,
        size: f32,
        max_width: f32,
        flags: u32,
    ) -> TextMetrics;
    fn zshot_ren_raster_text_bgra(
        ren: Handle,
        text: *const u8,
        len: usize,
        size: f32,
        color: u32,
        flags: u32,
        w: u32,
        h: u32,
        out: *mut u8,
        cap: usize,
    ) -> u64;
}

/// Virtual key codes used in shortcuts.
pub mod key {
    pub const BACKSPACE: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const ENTER: u32 = 0x0D;
    pub const ESCAPE: u32 = 0x1B;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const RIGHT: u32 = 0x27;
    pub const DELETE: u32 = 0x2E;
    pub const A: u32 = 0x41;
    pub const C: u32 = 0x43;
    pub const D: u32 = 0x44;
    pub const E: u32 = 0x45;
    pub const S: u32 = 0x53;
    pub const V: u32 = 0x56;
    pub const X: u32 = 0x58;
    pub const Y: u32 = 0x59;
    pub const Z: u32 = 0x5A;
}

/// Identifies a window in events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowId(Handle);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Overlay,
    Pin,
    PinToolbar,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

/// Positions are in physical pixels relative to the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    MouseMove {
        at: Point,
        modifiers: Modifiers,
    },
    MouseDown {
        at: Point,
        button: Button,
        modifiers: Modifiers,
    },
    MouseUp {
        at: Point,
        button: Button,
    },
    DoubleClick {
        at: Point,
        button: Button,
    },
    /// Positive notches scroll up.
    Wheel {
        at: Point,
        notches: f32,
    },
    KeyDown {
        key: u32,
        modifiers: Modifiers,
    },
    /// A typed character, never a control character.
    Char {
        char: char,
        modifiers: Modifiers,
    },
    /// What the input method shows but has not decided on yet.
    ImePreedit(String),
    ImeCommit(String),
    Resize {
        width: i32,
        height: i32,
    },
    Close,
    /// The first frame after a `present` that asked for it is on the screen.
    FrameShown,
    Focus(bool),
    Timer(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub window: WindowId,
    pub kind: WindowKind,
    pub input: Input,
}

/// Matches `ZSHOT_CURSOR_*`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Arrow = 0,
    Cross = 1,
    Hand = 2,
    IBeam = 3,
    SizeAll = 4,
    SizeNs = 5,
    SizeWe = 6,
    SizeNwse = 7,
    SizeNesw = 8,
}

/// Matches `ZSHOT_ICON_*`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Arrow = 0,
    Cancel = 1,
    Clear = 2,
    Complete = 3,
    LongCapture = 4,
    Mosaic = 5,
    Ocr = 6,
    Pen = 7,
    Pin = 8,
    Rect = 9,
    Redo = 10,
    Save = 11,
    Select = 12,
    Text = 13,
    Translate = 14,
    Undo = 15,
    Check = 16,
    Chevron = 17,
    Close = 18,
    Copy = 19,
    Folder = 20,
    General = 21,
    Hotkey = 22,
    Info = 23,
    Monitor = 24,
    SettingsOcr = 25,
    Screenshot = 26,
}

/// Flags for [`DrawList::text`]. Without any, text starts in the top left corner.
pub mod text {
    pub const CENTER: u32 = 1;
    pub const RIGHT: u32 = 2;
    /// Vertically centred.
    pub const MIDDLE: u32 = 4;
    pub const BOLD: u32 = 8;
    pub const ELLIPSIS: u32 = 16;
    pub const WRAP: u32 = 32;
    pub const MONO: u32 = 64;
}

struct Context(Handle);

impl Context {
    fn event(&self, raw: RawEvent) -> Option<Event> {
        let at = Point::new(raw.x, raw.y);
        let modifiers = Modifiers {
            alt: raw.modifiers & 1 != 0,
            ctrl: raw.modifiers & 2 != 0,
            shift: raw.modifiers & 4 != 0,
        };
        let button = match raw.button {
            0 => Button::Left,
            1 => Button::Right,
            _ => Button::Middle,
        };
        let input = match raw.kind {
            1 => Input::MouseMove { at, modifiers },
            2 => Input::MouseDown {
                at,
                button,
                modifiers,
            },
            3 => Input::MouseUp { at, button },
            4 => Input::DoubleClick { at, button },
            5 => Input::Wheel {
                at,
                notches: raw.data1 as f32 / 120.0,
            },
            6 => Input::KeyDown {
                key: raw.data1 as u32,
                modifiers,
            },
            8 => Input::Char {
                char: char::from_u32(raw.data1 as u32)?,
                modifiers,
            },
            9 => Input::ImePreedit(self.ime_text(zshot_ren_ime_preedit, raw.data1)),
            10 => Input::ImeCommit(self.ime_text(zshot_ren_ime_commit, raw.data1)),
            11 => Input::Resize {
                width: raw.data1 as i32,
                height: raw.data2 as i32,
            },
            12 => Input::Close,
            13 => Input::FrameShown,
            15 => Input::Focus(raw.data1 != 0),
            16 => Input::Timer(raw.data1 as u32),
            _ => return None,
        };
        let kind = match raw.window_kind {
            1 => WindowKind::Overlay,
            2 => WindowKind::Pin,
            3 => WindowKind::PinToolbar,
            4 => WindowKind::Settings,
            _ => return None,
        };
        Some(Event {
            window: WindowId(raw.window),
            kind,
            input,
        })
    }

    /// Polling stops at a commit, so the native buffers still belong to these events.
    fn ime_text(
        &self,
        read: unsafe extern "C" fn(Handle, *mut u8, usize) -> u64,
        len: i64,
    ) -> String {
        let mut buf = vec![0; usize::try_from(len).unwrap_or_default()];
        if !buf.is_empty() {
            let len = unsafe { read(self.0, buf.as_mut_ptr(), buf.len()) };
            buf.truncate(len as usize);
        }
        String::from_utf8_lossy(&buf).into_owned()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { zshot_ren_shutdown(self.0) }
    }
}

/// Creates windows and images. Clones share everything.
#[derive(Clone)]
pub struct Renderer(Rc<Context>);

impl Renderer {
    /// `device` is the `ID3D11Device` that captures the screen, or 0 for one of its own.
    pub fn new(device: u64) -> Option<Self> {
        match unsafe { zshot_ren_init(device) } {
            0 => None,
            handle => Some(Self(Rc::new(Context(handle)))),
        }
    }

    /// Dispatches pending messages, waiting up to `wait_ms` if there are none.
    pub fn poll(&self, wait_ms: u32) -> Vec<Event> {
        let raw = read_list::<_, 64>(|out, cap| unsafe {
            zshot_ren_poll_events(self.0.0, wait_ms, out, cap)
        });
        raw.into_iter()
            .filter_map(|event| self.0.event(event))
            .collect()
    }

    fn window(&self, handle: Handle) -> Option<Window> {
        (handle != 0).then(|| Window {
            handle,
            context: Rc::clone(&self.0),
        })
    }

    /// The window over all monitors. It stays hidden until it has something to show.
    pub fn create_overlay(&self) -> Option<Window> {
        self.window(unsafe { zshot_ren_overlay_create(self.0.0) })
    }

    pub fn create_pin(&self, rect: IRect) -> Option<Window> {
        self.create_floating(rect, false)
    }

    /// A floating window that never takes the keyboard.
    pub fn create_pin_toolbar(&self, rect: IRect) -> Option<Window> {
        self.create_floating(rect, true)
    }

    fn create_floating(&self, IRect { x, y, w, h }: IRect, no_activate: bool) -> Option<Window> {
        self.window(unsafe { zshot_ren_pin_create(self.0.0, x, y, w, h, no_activate.into()) })
    }

    /// Sizes are those of the content, in physical pixels.
    pub fn create_settings(&self, size: (i32, i32), min_size: (i32, i32)) -> Option<Window> {
        self.window(unsafe {
            zshot_ren_settings_open(self.0.0, size.0, size.1, min_size.0, min_size.1)
        })
    }

    pub fn upload(&self, image: &Image) -> Option<Texture> {
        let mut texture = Texture {
            id: 0,
            context: Rc::clone(&self.0),
        };
        texture.update(image).then_some(texture)
    }

    /// The width of a single line of text.
    pub fn text_width(&self, text: &str, size: f32) -> f32 {
        unsafe { zshot_ren_measure_text(self.0.0, text.as_ptr(), text.len(), size, 0.0, 0) }.width
    }

    /// Draws text into a premultiplied image that is just large enough.
    pub fn rasterize_text(&self, text: &str, size: f32, color: u32) -> Option<Image> {
        if text.is_empty() {
            return None;
        }
        let ren = self.0.0;
        let metrics =
            unsafe { zshot_ren_measure_text(ren, text.as_ptr(), text.len(), size, 0.0, 0) };
        let width = metrics.width.ceil().max(1.0) as u32;
        let height = metrics.height.ceil().max(1.0) as u32;
        let mut bgra = vec![0; width as usize * height as usize * 4];
        let written = unsafe {
            zshot_ren_raster_text_bgra(
                ren,
                text.as_ptr(),
                text.len(),
                size,
                color,
                0,
                width,
                height,
                bgra.as_mut_ptr(),
                bgra.len(),
            )
        };
        (written == bgra.len() as u64).then_some(Image {
            bgra,
            width,
            height,
        })
    }
}

/// An image in GPU memory.
pub struct Texture {
    id: u32,
    context: Rc<Context>,
}

impl Texture {
    /// Replaces the content; the size may change. Returns whether it worked.
    pub fn update(&mut self, image: &Image) -> bool {
        let id = unsafe {
            zshot_ren_upload_image(
                self.context.0,
                self.id,
                image.bgra.as_ptr(),
                image.bgra.len(),
                image.width,
                image.height,
            )
        };
        if id != 0 {
            self.id = id;
        }
        id != 0
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        if self.id != 0 {
            unsafe { zshot_ren_release_image(self.context.0, self.id) }
        }
    }
}

/// A native window, destroyed when it is dropped.
pub struct Window {
    handle: Handle,
    context: Rc<Context>,
}

impl Window {
    pub fn id(&self) -> WindowId {
        WindowId(self.handle)
    }

    pub fn hwnd(&self) -> u64 {
        unsafe { zshot_ren_win_hwnd(self.handle) }
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        let scale = unsafe { zshot_ren_win_dpi_scale(self.handle) };
        if scale >= 0.5 { scale } else { 1.0 }
    }

    pub fn set_cursor(&self, cursor: Cursor) {
        unsafe { zshot_ren_win_set_cursor(self.handle, cursor) }
    }

    /// Tells the input method where the text is being typed.
    pub fn set_ime_position(&self, at: Point) {
        unsafe {
            zshot_ren_win_set_ime_pos(self.handle, at.x.round() as i32, at.y.round() as i32);
        }
    }

    pub fn start_timer(&self, id: u32, interval_ms: u32) {
        unsafe { zshot_ren_win_set_timer(self.handle, id, interval_ms) };
    }

    pub fn stop_timer(&self, id: u32) {
        unsafe { zshot_ren_win_kill_timer(self.handle, id) }
    }

    /// Shows a frame. With `signal`, waits for it and reports [`Input::FrameShown`].
    pub fn present(&self, list: &DrawList, signal: bool) -> bool {
        let presented = unsafe {
            zshot_ren_present(
                self.context.0,
                self.handle,
                list.commands.as_ptr(),
                list.commands.len(),
                list.text.as_ptr(),
                list.text.len(),
                list.runs.as_ptr(),
                list.runs.len(),
                signal.into(),
            )
        };
        presented != 0
    }

    /// Covers the screen with a frozen picture of it. Only for the overlay.
    pub fn show_frozen(&self, frame: &Frame) -> bool {
        self.show_texture(frame.texture(), frame.rect())
    }

    fn show_texture(&self, texture: u64, IRect { x, y, w, h }: IRect) -> bool {
        let shown = unsafe {
            zshot_ren_overlay_show_freeze(self.context.0, self.handle, texture, x, y, w, h)
        };
        shown != 0
    }

    /// Hides the overlay and forgets the frozen picture.
    pub fn hide(&self) {
        unsafe { zshot_ren_overlay_hide(self.context.0, self.handle) }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { zshot_ren_overlay_is_visible(self.handle) != 0 }
    }

    /// Makes `hole` transparent for the eye and the mouse, except for `keep`.
    pub fn cut_out(&self, hole: IRect, keep: IRect) {
        unsafe {
            zshot_ren_overlay_set_cutout(
                self.handle,
                hole.x,
                hole.y,
                hole.w,
                hole.h,
                keep.x,
                keep.y,
                keep.w,
                keep.h,
            );
        }
    }

    /// Keeps the overlay out of captures until the hole is closed again. Waits until this works.
    pub fn exclude_from_capture(&self) {
        unsafe { zshot_ren_overlay_exclude_from_capture(self.handle) }
    }

    /// Also ends [`Self::exclude_from_capture`].
    pub fn clear_cut_out(&self) {
        self.cut_out(IRect::default(), IRect::default());
    }

    /// Position on the screen, including any frame.
    pub fn rect(&self) -> Option<IRect> {
        let IRect {
            mut x,
            mut y,
            mut w,
            mut h,
        } = IRect::default();
        let known = unsafe { zshot_ren_pin_get_rect(self.handle, &mut x, &mut y, &mut w, &mut h) };
        (known != 0).then_some(IRect::new(x, y, w, h))
    }

    /// Restores the window if it is minimised and brings it to the front.
    pub fn focus(&self) {
        unsafe { zshot_ren_settings_focus(self.handle) }
    }

    /// Shows a menu at a point of the screen and waits for a choice. `None` items are
    /// separators.
    pub fn popup_menu<T: Copy>(&self, items: &[Option<(T, &str)>], x: i32, y: i32) -> Option<T> {
        let mut labels = String::new();
        let raw: Vec<MenuItem> = (1..)
            .zip(items)
            .map(|(id, item)| {
                let label = item.as_ref().map_or("", |(_, label)| label);
                let label_offset = labels.len() as u32;
                labels.push_str(label);
                MenuItem {
                    id: if item.is_some() { id } else { 0 },
                    flags: 0,
                    label_offset,
                    label_len: label.len() as u32,
                }
            })
            .collect();
        let chosen = unsafe {
            zshot_ren_show_popup_menu(
                self.handle,
                x,
                y,
                raw.as_ptr(),
                raw.len(),
                labels.as_ptr(),
                labels.len(),
            )
        };
        let index = (chosen as usize).checked_sub(1)?;
        items.get(index)?.map(|(value, _)| value)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { zshot_ren_win_destroy(self.context.0, self.handle) }
    }
}

/// Moves several windows in one step, so that they do not drift apart while dragging.
pub fn move_windows<'a>(windows: impl IntoIterator<Item = (&'a Window, IRect)>) {
    let items: Vec<MoveItem> = windows
        .into_iter()
        .map(|(window, rect)| MoveItem {
            window: window.handle,
            rect,
            flags: 0,
            pad: 0,
        })
        .collect();
    unsafe { zshot_ren_pin_defer_pos(items.as_ptr(), items.len()) };
}

/// Everything that makes up a frame, in painting order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrawList {
    commands: Vec<Command>,
    text: String,
    runs: Vec<CoverageRun>,
}

impl DrawList {
    pub fn clear(&mut self) {
        self.commands.clear();
        self.text.clear();
        self.runs.clear();
    }

    fn push(&mut self, op: u32, rect: Rect, color: u32, p: [f32; 3]) -> &mut Command {
        self.commands.push(Command {
            op,
            color,
            rect: [rect.x, rect.y, rect.w, rect.h],
            p: [p[0], p[1], p[2], 0.0],
            ..Command::default()
        });
        self.commands.last_mut().expect("just pushed")
    }

    pub fn fill_rect(&mut self, rect: Rect, radius: f32, color: u32) {
        self.push(1, rect, color, [radius, 0.0, 0.0]);
    }

    pub fn stroke_rect(&mut self, rect: Rect, radius: f32, width: f32, color: u32) {
        self.push(2, rect, color, [radius, width, 0.0]);
    }

    pub fn line(&mut self, from: Point, to: Point, width: f32, color: u32) {
        self.push(
            3,
            Rect::new(from.x, from.y, to.x, to.y),
            color,
            [width, 0.0, 0.0],
        );
    }

    /// Darkens everything outside of `rect`.
    pub fn dim_except(&mut self, rect: Rect, color: u32) {
        self.push(4, rect, color, [0.0; 3]);
    }

    pub fn icon(&mut self, rect: Rect, icon: Icon, color: u32) {
        self.push(5, rect, color, [0.0; 3]).aux[0] = icon as u32;
    }

    /// `flags` are a combination of the constants in [`text`](self::text).
    pub fn text(&mut self, rect: Rect, text: &str, size: f32, color: u32, flags: u32) {
        let offset = self.text.len() as u32;
        self.text.push_str(text);
        let command = self.push(6, rect, color, [size, 0.0, 0.0]);
        command.flags = flags;
        command.aux = [offset, text.len() as u32, 0];
    }

    /// Enlarges the frozen picture around `center` and names the colour there.
    pub fn magnifier(&mut self, rect: Rect, center: Point, zoom: f32) {
        self.push(7, rect, 0, [center.x, center.y, zoom]).flags = 1;
    }

    /// Paints a coverage mask that was moved by `offset`.
    pub fn coverage(&mut self, offset: Point, runs: &[CoverageRun], color: u32) {
        let first = self.runs.len() as u32;
        self.runs.extend_from_slice(runs);
        let rect = Rect::new(offset.x, offset.y, 0.0, 0.0);
        self.push(8, rect, color, [1.0, 0.0, 0.0]).aux = [first, runs.len() as u32, 0];
    }

    pub fn image(&mut self, rect: Rect, texture: &Texture) {
        self.push(9, rect, 0, [1.0, 0.0, 0.0]).aux[0] = texture.id;
    }

    /// Limits everything until [`Self::pop_clip`] to `rect`.
    pub fn push_clip(&mut self, rect: Rect, radius: f32) {
        self.push(10, rect, 0, [radius, 0.0, 0.0]);
    }

    pub fn pop_clip(&mut self) {
        self.push(11, Rect::default(), 0, [0.0; 3]);
    }

    pub fn fill_ellipse(&mut self, bounds: Rect, color: u32) {
        self.push(12, bounds, color, [0.0; 3]);
    }

    pub fn stroke_ellipse(&mut self, bounds: Rect, width: f32, color: u32) {
        self.push(13, bounds, color, [0.0, width, 0.0]);
    }

    /// A dashed outline that moves with time.
    pub fn marching_ants(&mut self, rect: Rect, elapsed_s: f32, scale: f32, color: u32) {
        self.push(14, rect, color, [elapsed_s, scale, 5.0]);
    }

    pub fn shadow(&mut self, rect: Rect, radius: f32, blur: f32, offset_y: f32, color: u32) {
        self.push(15, rect, color, [radius, blur, offset_y]);
    }
}

const _: () = assert!(size_of::<Command>() == 56 && ptr::null::<Command>().is_null());

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn zshot_ren_create_test_texture(ren: Handle, w: u32, h: u32, argb: u32) -> u64;
        fn zshot_ren_release_test_texture(texture: u64);
        fn zshot_ren_verify_overlay_invariants(window: Handle) -> u32;
        fn zshot_ren_overlay_cached_pixel(
            window: Handle,
            x: *mut i32,
            y: *mut i32,
            argb: *mut u32,
        ) -> i32;
    }

    const COLOR: u32 = 0xFF33_CC66;

    /// An overlay that shows a plain colour instead of a screenshot.
    struct Frozen {
        renderer: Renderer,
        overlay: Window,
        texture: u64,
    }

    impl Frozen {
        fn new() -> Self {
            let renderer = Renderer::new(0).unwrap();
            let overlay = renderer.create_overlay().unwrap();
            let texture = unsafe { zshot_ren_create_test_texture(renderer.0.0, 640, 480, COLOR) };
            assert_ne!(texture, 0);
            Self {
                renderer,
                overlay,
                texture,
            }
        }

        fn show(&self) {
            assert!(
                self.overlay
                    .show_texture(self.texture, IRect::new(0, 0, 640, 480))
            );
        }

        fn frames_shown(&self) -> usize {
            let events = self.renderer.poll(20);
            events
                .iter()
                .filter(|event| event.input == Input::FrameShown)
                .count()
        }

        fn sampled_pixel(&self) -> Option<(i32, i32, u32)> {
            let (mut x, mut y, mut argb) = (0, 0, 0);
            let handle = self.overlay.handle;
            let known =
                unsafe { zshot_ren_overlay_cached_pixel(handle, &mut x, &mut y, &mut argb) };
            (known != 0).then_some((x, y, argb))
        }
    }

    impl Drop for Frozen {
        fn drop(&mut self) {
            self.overlay.hide();
            unsafe { zshot_ren_release_test_texture(self.texture) }
        }
    }

    #[test]
    fn overlay_shows_hides_and_reports_its_first_frame() {
        let frozen = Frozen::new();
        const TOPMOST_TOOL_WINDOW: u32 = 55;
        const HIDDEN_FROM_CAPTURE: u32 = 8;
        let invariants = || unsafe { zshot_ren_verify_overlay_invariants(frozen.overlay.handle) };
        assert_eq!(invariants(), TOPMOST_TOOL_WINDOW);
        assert!(!frozen.overlay.is_visible());

        let mut list = DrawList::default();
        list.dim_except(Rect::new(100.0, 100.0, 200.0, 100.0), 0x3300_0000);
        list.marching_ants(Rect::new(100.0, 100.0, 200.0, 100.0), 0.5, 1.0, 0xFFFF_FFFF);
        list.text(
            Rect::new(110.0, 110.0, 0.0, 0.0),
            "标注 Hello",
            20.0,
            0xFFFA_3C3C,
            0,
        );
        for signal in [true, false] {
            frozen.show();
            assert!(frozen.overlay.present(&list, signal));
            assert!(frozen.overlay.is_visible());
            assert_eq!(frozen.frames_shown(), 1, "signal = {signal}");
            assert!(frozen.overlay.present(&list, false));
            assert_eq!(frozen.frames_shown(), 0, "only the first frame is reported");
            // NVIDIA's instant replay stops if this is set during normal use.
            assert_eq!(invariants(), TOPMOST_TOOL_WINDOW);
            frozen.overlay.exclude_from_capture();
            let hole = IRect::new(100, 100, 200, 100);
            frozen.overlay.cut_out(hole, IRect::new(100, 180, 200, 44));
            assert_eq!(invariants(), TOPMOST_TOOL_WINDOW | HIDDEN_FROM_CAPTURE);
            frozen.overlay.clear_cut_out();
            assert_eq!(invariants(), TOPMOST_TOOL_WINDOW);
            frozen.overlay.hide();
            assert!(!frozen.overlay.is_visible());
            assert_eq!(invariants(), TOPMOST_TOOL_WINDOW);
        }
    }

    #[test]
    fn magnifier_samples_the_frozen_picture() {
        let frozen = Frozen::new();
        frozen.show();
        assert_eq!(frozen.sampled_pixel(), None);
        let mut list = DrawList::default();
        for (x, y) in [(320, 240), (100, 80)] {
            list.clear();
            let rect = Rect::new(20.0, 20.0, 150.0, 150.0);
            list.magnifier(rect, Point::new(x as f32, y as f32), 10.0);
            // Later samples arrive a few frames late, to keep the overlay fluid.
            let sampled = (0..30).any(|_| {
                assert!(frozen.overlay.present(&list, false));
                frozen.sampled_pixel() == Some((x, y, COLOR))
            });
            assert!(sampled, "{:?}", frozen.sampled_pixel());
        }
    }

    #[test]
    fn floating_windows_move_together() {
        let renderer = Renderer::new(0).unwrap();
        let rects = [
            IRect::new(100, 100, 160, 120),
            IRect::new(260, 100, 160, 120),
        ];
        let pins = rects.map(|rect| renderer.create_pin(rect).unwrap());
        let moved = rects.map(|rect| rect.offset(40, 30));
        move_windows(pins.iter().zip(moved));
        assert_eq!([pins[0].rect(), pins[1].rect()], moved.map(Some));
        let larger = IRect::new(100, 100, 320, 240);
        move_windows([(&pins[0], larger)]);
        assert_eq!(pins[0].rect(), Some(larger));
        let toolbar = renderer
            .create_pin_toolbar(IRect::new(100, 350, 360, 44))
            .unwrap();
        assert!(toolbar.present(&DrawList::default(), false));
        assert_ne!(toolbar.hwnd(), pins[0].hwnd());
    }

    #[test]
    fn textures_stay_valid_when_others_are_released() {
        let renderer = Renderer::new(0).unwrap();
        let image = |width: u32, height: u32| Image {
            bgra: vec![0xE0; width as usize * height as usize * 4],
            width,
            height,
        };
        let first = renderer.upload(&image(32, 32)).unwrap();
        let mut second = renderer.upload(&image(32, 32)).unwrap();
        assert_ne!(first.id, second.id);
        drop(first);
        let third = renderer.upload(&image(32, 32)).unwrap();
        assert_ne!(third.id, second.id);
        let id = second.id;
        assert!(second.update(&image(64, 48)) && second.id == id);
        assert!(renderer.upload(&Image::default()).is_none());

        let pin = renderer.create_pin(IRect::new(80, 80, 128, 96)).unwrap();
        let mut list = DrawList::default();
        list.push_clip(Rect::new(0.0, 0.0, 128.0, 96.0), 6.0);
        list.image(Rect::new(0.0, 0.0, 64.0, 64.0), &second);
        list.image(Rect::new(64.0, 0.0, 64.0, 64.0), &third);
        list.pop_clip();
        list.icon(Rect::new(4.0, 4.0, 12.0, 12.0), Icon::Close, 0xFFFF_FFFF);
        assert!(pin.present(&list, false));
    }

    #[test]
    fn settings_window_reports_its_scale() {
        let renderer = Renderer::new(0).unwrap();
        let window = renderer.create_settings((920, 660), (720, 480)).unwrap();
        assert!((0.5..=5.0).contains(&window.scale()));
        window.focus();
        window.set_cursor(Cursor::Hand);
        window.set_ime_position(Point::new(240.0, 180.0));
        assert!(window.present(&DrawList::default(), false));
    }

    #[test]
    fn text_is_rasterised_in_colour() {
        let renderer = Renderer::new(0).unwrap();
        let image = renderer
            .rasterize_text("截图标注 Hello 123", 20.0, 0xFFFA_3C3C)
            .unwrap();
        assert!(image.width > 80 && image.height > 16);
        let red = image
            .pixels()
            .iter()
            .filter(|[b, _, r, a]| *a > 128 && r > b)
            .count();
        assert!(red > 50);
        assert!(renderer.rasterize_text("", 20.0, 0xFFFA_3C3C).is_none());
        assert!(renderer.text_width("aaaa", 13.0) > renderer.text_width("a", 13.0));
    }
}
