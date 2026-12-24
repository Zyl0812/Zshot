//! The frozen screen on which an area is selected, annotated, read, translated or scrolled.

use std::time::Instant;

use crate::capture::{Capturer, Frame, LiveCapture};
use crate::config::ScreenshotConfig;
use crate::editor::document::{Press, Session, TextDraft, Tool};
use crate::editor::longcapture::{self, Progress, Stitcher};
use crate::editor::raster::Canvas;
use crate::editor::theme;
use crate::editor::toolbar::{self, Item, PanelSize, PanelY};
use crate::error::Result;
use crate::geom::{self, Handle, Hit, IRect, Point, Rect};
use crate::image::Image;
use crate::platform;
use crate::render::{
    Button, Cursor, DrawList, Event, Icon, Input, Modifiers, Renderer, Window, key, text,
};
use crate::ui::{self, Destination, Export, Preview, Shadow};

const ANTS_TIMER: u32 = 1;
const ANTS_INTERVAL_MS: u32 = 33;
const LONG_CAPTURE_TIMER: u32 = 2;
const LONG_CAPTURE_INTERVAL_MS: u32 = 450;

/// Movements up to this many pixels are clicks, not drags.
const MIN_DRAG: f32 = 5.0;
const HANDLE_SIZE: f32 = 8.0;
const DIM: u32 = 0x3300_0000;
const DARK_PILL: u32 = 0xCC19_1A1D;
const SHADOW: Shadow = Shadow {
    blur: 14.0,
    offset: 4.0,
};

const STROKE_PRESETS: [f32; 5] = [2.0, 4.0, 6.0, 8.0, 12.0];
const MOSAIC_PRESETS: [i32; 5] = [8, 12, 16, 24, 32];
const CHIP_HEIGHT: f32 = 24.0;
const CHIP_GAP: f32 = 6.0;

const PANEL_WIDTH: f32 = 320.0;
const PANEL_PADDING: f32 = 10.0;
const PANEL_TITLE_HEIGHT: f32 = 22.0;
const PANEL_ACTIONS_HEIGHT: f32 = 34.0;
const PANEL_LINE_HEIGHT: f32 = 19.0;
/// How many characters are assumed to fit on a line when estimating the height.
const PANEL_LINE_CHARS: usize = 20;
const PANEL_MARGIN: f32 = 4.0;

/// Something the overlay cannot do itself.
#[derive(Debug)]
pub enum Action {
    /// The user cancelled.
    Close,
    Export(Export),
    /// Keep the image on the screen at this position.
    Pin {
        image: Image,
        x: i32,
        y: i32,
    },
    /// Read the text and report it with [`Overlay::text_recognized`].
    Recognize {
        request: u64,
        image: Image,
    },
    /// Translate and report it with [`Overlay::text_translated`].
    Translate {
        request: u64,
        text: String,
    },
}

/// What happens after an input.
enum Outcome {
    Ignored,
    Redraw,
    /// Redraw, and let the host do something.
    Request(Action),
    /// The overlay is done.
    Finish(Action),
}

struct Panel {
    title: &'static str,
    body: String,
    busy: bool,
    scroll: f32,
}

impl Panel {
    fn busy(title: &'static str, body: &str) -> Self {
        Self {
            title,
            body: body.into(),
            busy: true,
            scroll: 0.0,
        }
    }

    fn done(title: &'static str, body: impl Into<String>) -> Self {
        Self {
            title,
            body: body.into(),
            busy: false,
            scroll: 0.0,
        }
    }

    fn content_height(&self, scale: f32) -> f32 {
        let lines: usize = self
            .body
            .split('\n')
            .map(|line| line.chars().count() / PANEL_LINE_CHARS + 1)
            .sum();
        (lines as f32 * PANEL_LINE_HEIGHT + 8.0) * scale
    }
}

struct PanelLayout {
    bounds: Rect,
    body: Rect,
    close: Rect,
    /// The translate and copy buttons, once there is something to translate or copy.
    actions: Option<(Rect, Rect)>,
}

struct PopupLayout {
    bounds: Rect,
    swatches: Rect,
    chips: [Rect; 5],
}

struct LongCapture {
    stitcher: Stitcher,
    /// `None` if the selection spans several monitors; then every poll captures all of them.
    live: Option<LiveCapture>,
    /// The scrolling area on the virtual screen.
    area: IRect,
    full: bool,
    status: String,
}

struct LongCaptureBar {
    bounds: Rect,
    finish: Rect,
    cancel: Rect,
}

enum Phase {
    /// Waiting for a click on a window or a drag.
    Selecting,
    /// An area is selected and can be annotated.
    Editing,
    LongCapture(Box<LongCapture>),
}

#[derive(Clone, Copy)]
struct Selection {
    rect: Rect,
    /// Drawn by hand, as opposed to snapped to a window.
    dragged: bool,
}

/// What the left button holds on to while it is down.
#[derive(Clone, Copy)]
enum Grab {
    /// Drawing the selection, starting here.
    NewSelection(Point),
    MoveSelection {
        from: Point,
        original: Rect,
    },
    ResizeSelection {
        handle: Handle,
        original: Rect,
    },
    /// Drawing or moving an annotation.
    Annotation,
}

/// The parts of the system that a screenshot works with.
struct Screen {
    capturer: Capturer,
    renderer: Renderer,
    window: Window,
}

/// One screenshot, from the hotkey until the overlay closes. All coordinates are pixels of the
/// frame, which are also pixels of the overlay window.
struct Shot {
    frame: Frame,
    /// Position of the frame on the virtual screen.
    rect: IRect,
    /// Physical pixels per logical pixel.
    scale: f32,
    opened: Instant,
    monitors: Vec<Rect>,
    snap_windows: Vec<Rect>,
    /// The toolbar buttons that are not hidden.
    items: Vec<Item>,
    /// Finish as soon as something is selected.
    copy_only: bool,

    phase: Phase,
    selection: Option<Selection>,
    /// The window under the cursor while selecting.
    hovered_window: Option<Rect>,
    hovered_item: Option<Item>,
    mouse: Point,
    grab: Option<Grab>,
    /// The right button already did something when it went down.
    right_button_used: bool,

    editor: Session,
    preview: Preview,
    panel: Option<Panel>,
    /// The request whose answer the panel is waiting for.
    pending: Option<Pending>,
}

#[derive(Clone, Copy)]
struct Pending {
    request: u64,
    translate: bool,
}

pub struct Overlay {
    screen: Screen,
    shot: Option<Shot>,
    list: DrawList,
    requests: u64,
}

impl Overlay {
    pub fn new(capturer: Capturer, renderer: Renderer) -> Option<Self> {
        let window = renderer.create_overlay()?;
        Some(Self {
            screen: Screen {
                capturer,
                renderer,
                window,
            },
            shot: None,
            list: DrawList::default(),
            requests: 0,
        })
    }

    /// Moves to another graphics device. Closes the overlay, because its frame is lost with the
    /// old one. Returns whether it worked.
    pub fn replace_device(&mut self, capturer: Capturer, renderer: Renderer) -> bool {
        let Some(window) = renderer.create_overlay() else {
            return false;
        };
        self.close();
        self.screen = Screen {
            capturer,
            renderer,
            window,
        };
        true
    }

    pub fn is_open(&self) -> bool {
        self.shot.is_some()
    }

    pub fn hwnd(&self) -> u64 {
        self.screen.window.hwnd()
    }

    /// Shows `frame`. `windows` are the areas a click selects, front to back, on the virtual
    /// screen.
    pub fn open(
        &mut self,
        frame: Frame,
        windows: &[IRect],
        settings: &ScreenshotConfig,
        copy_only: bool,
    ) -> bool {
        self.close();
        let window = &self.screen.window;
        if !window.show_frozen(&frame) {
            return false;
        }
        let rect = frame.rect();
        let local = |r: IRect| Rect::from(r.offset(-rect.x, -rect.y));
        let snap_windows: Vec<Rect> = windows
            .iter()
            .filter(|r| r.w > 5 && r.h > 5)
            .map(|r| local(*r))
            .collect();
        let cursor = platform::cursor_relative_to(rect.x, rect.y);
        let mouse = Point::new(
            geom::clamp(cursor.x, 0.0, (rect.w - 1) as f32),
            geom::clamp(cursor.y, 0.0, (rect.h - 1) as f32),
        );
        window.set_cursor(Cursor::Cross);
        window.start_timer(ANTS_TIMER, ANTS_INTERVAL_MS);
        self.shot = Some(Shot {
            rect,
            scale: window.scale(),
            opened: Instant::now(),
            monitors: self
                .screen
                .capturer
                .monitors()
                .iter()
                .map(|m| local(m.rect))
                .collect(),
            hovered_window: window_at(&snap_windows, mouse),
            snap_windows,
            items: toolbar::visible(&Item::OVERLAY, &settings.hidden_toolbar_items),
            copy_only,
            phase: Phase::Selecting,
            selection: None,
            hovered_item: None,
            mouse,
            grab: None,
            right_button_used: false,
            editor: Session::new(&settings.annotation),
            preview: Preview::default(),
            panel: None,
            pending: None,
            frame,
        });
        self.redraw(true);
        true
    }

    pub fn close(&mut self) {
        if self.shot.take().is_some() {
            let window = &self.screen.window;
            window.stop_timer(ANTS_TIMER);
            window.stop_timer(LONG_CAPTURE_TIMER);
            window.clear_cut_out();
            window.hide();
        }
    }

    fn redraw(&mut self, first: bool) {
        let Some(shot) = &mut self.shot else {
            return;
        };
        let Shot {
            frame,
            preview,
            editor,
            rect,
            ..
        } = shot;
        preview.update(editor, rect.w, rect.h, |region| frame.read(region));
        self.list.clear();
        shot.draw(&mut self.list);
        self.screen.window.present(&self.list, first);
    }

    pub fn handle(&mut self, event: Event) -> Option<Action> {
        let Some(shot) = &mut self.shot else {
            // Some display changes bring hidden windows back.
            if self.screen.window.is_visible() {
                self.screen.window.hide();
            }
            return None;
        };
        self.requests += 1;
        match shot.handle(event.input, &self.screen, self.requests) {
            Outcome::Ignored => None,
            Outcome::Redraw => {
                self.redraw(false);
                None
            }
            Outcome::Request(action) => {
                self.redraw(false);
                Some(action)
            }
            Outcome::Finish(action) => {
                self.close();
                Some(action)
            }
        }
    }

    /// Answers [`Action::Recognize`]. Answers that nobody waits for any more are ignored.
    pub fn text_recognized(&mut self, request: u64, result: Result<String>) -> Option<Action> {
        let shot = self.shot.as_mut()?;
        let pending = shot.pending.take_if(|pending| pending.request == request)?;
        let failed = if pending.translate {
            "翻译失败"
        } else {
            "识别失败"
        };
        let mut action = None;
        shot.panel = Some(match result {
            Err(e) => Panel::done(failed, e.to_string()),
            Ok(text) if text.trim().is_empty() => Panel::done(
                if pending.translate {
                    failed
                } else {
                    "文字识别"
                },
                "未识别到文字",
            ),
            Ok(text) if pending.translate => {
                shot.pending = Some(pending);
                action = Some(Action::Translate { request, text });
                Panel::busy("翻译", "翻译中…")
            }
            Ok(text) => Panel::done("文字识别", text),
        });
        self.redraw(false);
        action
    }

    /// Answers [`Action::Translate`].
    pub fn text_translated(&mut self, request: u64, result: Result<String>) {
        let Some(shot) = &mut self.shot else {
            return;
        };
        if shot
            .pending
            .take_if(|pending| pending.request == request)
            .is_none()
        {
            return;
        }
        shot.panel = Some(match result {
            Ok(text) => Panel::done("翻译", text),
            Err(e) => Panel::done("翻译失败", e.to_string()),
        });
        self.redraw(false);
    }
}

fn window_at(windows: &[Rect], p: Point) -> Option<Rect> {
    windows.iter().copied().find(|rect| rect.contains(p))
}

/// Shrinks a hole so that a bar lying over it stays intact.
fn hole_beside_bar(hole: IRect, bar: IRect) -> IRect {
    if bar.bottom() <= hole.y || bar.y >= hole.bottom() {
        hole
    } else if bar.y < hole.y + hole.h / 2 {
        IRect::from_edges(
            hole.x,
            bar.bottom().min(hole.bottom()),
            hole.right(),
            hole.bottom(),
        )
    } else {
        IRect::from_edges(hole.x, hole.y, hole.right(), bar.y.max(hole.y))
    }
}

/// The smallest rectangle of whole pixels around `r`.
fn outer_pixels(r: Rect) -> IRect {
    IRect::from_edges(
        r.x.floor() as i32,
        r.y.floor() as i32,
        r.right().ceil() as i32,
        r.bottom().ceil() as i32,
    )
}

/// Layout
impl Shot {
    fn is_editing(&self) -> bool {
        matches!(self.phase, Phase::Editing)
    }

    fn selection_rect(&self) -> Rect {
        self.selection
            .map(|selection| selection.rect)
            .unwrap_or_default()
    }

    /// The highlighted area: the selection, or else the window under the cursor.
    fn highlighted(&self) -> Option<Rect> {
        self.selection
            .map(|selection| selection.rect)
            .or(self.hovered_window)
    }

    /// The highlighted area in whole pixels of the frame.
    fn area(&self) -> Option<IRect> {
        let selection = self
            .selection
            .or(self.hovered_window.map(|rect| Selection {
                rect,
                dragged: false,
            }))?;
        let area =
            geom::covered_pixels(selection.rect, selection.dragged, self.rect.w, self.rect.h);
        (area.w >= 2 && area.h >= 2).then_some(area)
    }

    /// The monitor that menus and panels have to stay on.
    fn monitor(&self) -> Rect {
        let at = self
            .selection
            .map_or(self.mouse, |selection| selection.rect.center());
        let whole = Rect::new(0.0, 0.0, self.rect.w as f32, self.rect.h as f32);
        self.monitors
            .iter()
            .copied()
            .find(|monitor| monitor.contains(at))
            .unwrap_or(whole)
    }

    fn toolbar(&self) -> Option<Rect> {
        if !self.is_editing() {
            return None;
        }
        let (w, h) = (
            toolbar::bar_width(self.items.len()) * self.scale,
            toolbar::H * self.scale,
        );
        let gap = toolbar::ANCHOR_GAP * self.scale;
        let at = toolbar::place_toolbar(self.selection_rect(), w, h, self.monitor(), gap);
        Some(Rect::new(at.x, at.y, w, h))
    }

    fn item_at(&self, p: Point) -> Option<Item> {
        toolbar::item_at(p, self.toolbar()?, &self.items)
    }

    /// The popup with colours and stroke widths.
    fn popup(&self) -> Option<PopupLayout> {
        if !self.editor.color_open {
            return None;
        }
        let bar = self.toolbar()?;
        let index = self.items.iter().position(|item| *item == Item::Color)?;
        let button = toolbar::item_rect(bar, index, self.items.len());
        let s = self.scale;
        let (width, swatches_h) = toolbar::swatches_size();
        let height = swatches_h + CHIP_GAP + CHIP_HEIGHT;
        let gap = toolbar::ANCHOR_GAP * s;
        let at = toolbar::place_popup(button, bar, width * s, height * s, self.monitor(), gap);
        let chip_width = (width - 2.0 * toolbar::PAD - 4.0 * CHIP_GAP) / 5.0;
        Some(PopupLayout {
            bounds: Rect::new(at.x, at.y, width * s, height * s),
            swatches: Rect::new(at.x, at.y, width * s, swatches_h * s),
            chips: std::array::from_fn(|i| {
                Rect::new(
                    at.x + (toolbar::PAD + i as f32 * (chip_width + CHIP_GAP)) * s,
                    at.y + (swatches_h + CHIP_GAP - toolbar::PAD / 2.0) * s,
                    chip_width * s,
                    CHIP_HEIGHT * s,
                )
            }),
        })
    }

    fn panel_layout(&self) -> Option<PanelLayout> {
        let panel = self.panel.as_ref()?;
        let bar = self.toolbar()?;
        let s = self.scale;
        let monitor = self.monitor();
        let has_actions = !panel.busy && !panel.body.is_empty();
        let actions_h = if has_actions {
            PANEL_ACTIONS_HEIGHT
        } else {
            0.0
        };
        let header_h = PANEL_PADDING + PANEL_TITLE_HEIGHT + 6.0;
        let chrome = header_h + PANEL_PADDING + actions_h;
        let size = PanelSize {
            w: PANEL_WIDTH * s,
            chrome: chrome * s,
            body_min: 48.0 * s,
            body_max: 260.0 * s,
            gap: toolbar::ANCHOR_GAP * s,
            margin: PANEL_MARGIN * s,
        };
        let place = toolbar::place_panel(bar, self.selection_rect(), monitor, size);
        let body_h = geom::clamp(panel.content_height(s), 28.0 * s, place.body_max_h);
        let height = chrome * s + body_h;
        let y = match place.y {
            PanelY::BelowBar => bar.bottom() + size.gap,
            PanelY::AboveBar => (bar.y - size.gap - height).max(monitor.y + size.margin),
            PanelY::Top(y) => y,
        };
        let bounds = Rect::new(place.x, y, size.w, height);
        let inner = bounds.inset(PANEL_PADDING * s);
        let button = |from_right: f32| {
            let (w, h) = (56.0 * s, 26.0 * s);
            Rect::new(inner.right() - from_right * s - w, inner.bottom() - h, w, h)
        };
        let close = 22.0 * s;
        Some(PanelLayout {
            bounds,
            body: Rect::new(inner.x, bounds.y + header_h * s, inner.w, body_h),
            close: Rect::new(inner.right() - close, inner.y - s, close, close),
            actions: has_actions.then(|| (button(64.0), button(0.0))),
        })
    }

    fn long_capture_bar(&self, status: &str) -> LongCaptureBar {
        let s = self.scale;
        let (pad, gap) = (12.0 * s, 8.0 * s);
        let (button_w, button_h) = (56.0 * s, 28.0 * s);
        let status_w = (status.chars().count() as f32 * 13.0).max(130.0) * s;
        let width = pad + status_w + 2.0 * (gap + button_w) + pad;
        let height = toolbar::H * s;
        let anchor_gap = toolbar::ANCHOR_GAP * s;
        let at = toolbar::place_toolbar(
            self.selection_rect(),
            width,
            height,
            self.monitor(),
            anchor_gap,
        );
        let bounds = Rect::new(at.x, at.y, width, height);
        let button_y = bounds.y + (height - button_h) / 2.0;
        let cancel = Rect::new(
            bounds.right() - pad - button_w,
            button_y,
            button_w,
            button_h,
        );
        LongCaptureBar {
            bounds,
            finish: cancel.offset(-gap - button_w, 0.0),
            cancel,
        }
    }

    fn is_on_controls(&self, p: Point) -> bool {
        self.toolbar().is_some_and(|bar| bar.contains(p))
            || self.popup().is_some_and(|popup| popup.bounds.contains(p))
            || self
                .panel_layout()
                .is_some_and(|panel| panel.bounds.contains(p))
    }

    fn cursor(&self) -> Cursor {
        let p = self.mouse;
        if self.editor.text.is_some() {
            return Cursor::IBeam;
        }
        match &self.phase {
            Phase::Selecting => return Cursor::Cross,
            Phase::LongCapture(capture) => {
                let bar = self.long_capture_bar(&capture.status);
                let on_button = bar.finish.contains(p) || bar.cancel.contains(p);
                return if on_button {
                    Cursor::Hand
                } else {
                    Cursor::Arrow
                };
            }
            Phase::Editing => {}
        }
        let on_panel_button = self.panel_layout().is_some_and(|panel| {
            panel.close.contains(p)
                || panel
                    .actions
                    .is_some_and(|(translate, copy)| translate.contains(p) || copy.contains(p))
        });
        let on_popup = self.popup().is_some_and(|popup| popup.bounds.contains(p));
        if on_panel_button || on_popup || self.item_at(p).is_some() {
            return Cursor::Hand;
        }
        match self.editor.tool {
            Tool::Text => Cursor::IBeam,
            Tool::Select => {
                match geom::hit_test(self.selection_rect(), p, HANDLE_SIZE * self.scale) {
                    Hit::Outside => Cursor::Arrow,
                    Hit::Inside => Cursor::SizeAll,
                    Hit::Handle(handle) => match (handle.horizontal, handle.vertical) {
                        (0, _) => Cursor::SizeNs,
                        (_, 0) => Cursor::SizeWe,
                        (h, v) if h == v => Cursor::SizeNwse,
                        _ => Cursor::SizeNesw,
                    },
                }
            }
            _ => Cursor::Cross,
        }
    }
}

/// Input
impl Shot {
    fn handle(&mut self, input: Input, screen: &Screen, request: u64) -> Outcome {
        match input {
            Input::Timer(ANTS_TIMER) => Outcome::Redraw,
            Input::Timer(LONG_CAPTURE_TIMER) => self.poll_long_capture(screen),
            Input::Close => Outcome::Finish(Action::Close),
            Input::MouseMove { at, .. } => {
                self.mouse_moved(at);
                screen.window.set_cursor(self.cursor());
                Outcome::Redraw
            }
            Input::MouseDown {
                at,
                button,
                modifiers,
            } => match button {
                Button::Left => self.left_pressed(at, modifiers, screen, request),
                Button::Right => self.right_pressed(),
                Button::Middle => Outcome::Ignored,
            },
            Input::MouseUp { at, button } => match button {
                Button::Left => self.left_released(at, screen),
                Button::Right => self.right_released(screen),
                Button::Middle => Outcome::Ignored,
            },
            Input::DoubleClick {
                at,
                button: Button::Left,
            } => self.double_clicked(at, screen),
            Input::Wheel { at, notches } => self.scroll_panel(at, notches),
            Input::KeyDown { key, modifiers } => self.key_pressed(key, modifiers, screen),
            Input::Char { char, .. } => self.edit_text(|draft| {
                draft.insert(char.encode_utf8(&mut [0; 4]));
                true
            }),
            Input::ImeCommit(text) => self.edit_text(|draft| {
                draft.insert(&text);
                true
            }),
            Input::ImePreedit(text) => self.edit_text(|draft| {
                draft.compose(text);
                true
            }),
            _ => Outcome::Ignored,
        }
    }

    /// Changes the text being typed, if there is any; `edit` returns whether something changed.
    fn edit_text(&mut self, edit: impl FnOnce(&mut TextDraft) -> bool) -> Outcome {
        if self.editor.text.as_mut().is_some_and(edit) {
            Outcome::Redraw
        } else {
            Outcome::Ignored
        }
    }

    fn mouse_moved(&mut self, at: Point) {
        self.mouse = at;
        self.hovered_item = self.item_at(at);
        let bounds = Rect::new(0.0, 0.0, self.rect.w as f32, self.rect.h as f32);
        match self.grab {
            Some(Grab::NewSelection(from)) => {
                if (at.x - from.x).abs() > MIN_DRAG || (at.y - from.y).abs() > MIN_DRAG {
                    self.selection = Some(Selection {
                        rect: Rect::from_corners(from, at),
                        dragged: true,
                    });
                }
            }
            Some(Grab::MoveSelection { from, original }) => {
                let moved = geom::move_rect(original, at.x - from.x, at.y - from.y, bounds);
                self.reshape_selection(moved);
            }
            Some(Grab::ResizeSelection { handle, original }) => {
                self.reshape_selection(handle.resize(original, at, bounds, MIN_DRAG));
            }
            Some(Grab::Annotation) => self.editor.drag(at),
            None => {
                if let Phase::Selecting = self.phase {
                    self.hovered_window = window_at(&self.snap_windows, at);
                }
            }
        }
    }

    fn reshape_selection(&mut self, rect: Rect) {
        if let Some(selection) = &mut self.selection {
            selection.rect = rect;
        }
    }

    fn left_pressed(
        &mut self,
        at: Point,
        modifiers: Modifiers,
        screen: &Screen,
        request: u64,
    ) -> Outcome {
        self.mouse = at;
        match &self.phase {
            Phase::Selecting => {
                self.grab = Some(Grab::NewSelection(at));
                Outcome::Redraw
            }
            Phase::LongCapture(capture) => {
                let bar = self.long_capture_bar(&capture.status);
                if bar.finish.contains(at) {
                    return self.finish_long_capture();
                }
                if bar.cancel.contains(at) {
                    return self.cancel_long_capture(screen);
                }
                // Clicking beside the bar must not take the wheel away from the page.
                focus_area(capture.area, &screen.window);
                Outcome::Ignored
            }
            Phase::Editing => {
                if let Some(popup) = self.popup().filter(|popup| popup.bounds.contains(at)) {
                    self.popup_clicked(&popup, at);
                    return Outcome::Redraw;
                }
                if let Some(item) = self.item_at(at) {
                    return self.item_clicked(item, modifiers, screen, request);
                }
                self.editor.color_open = false;
                if let Some(panel) = self
                    .panel_layout()
                    .filter(|panel| panel.bounds.contains(at))
                {
                    return self.panel_clicked(&panel, at, request);
                }
                self.editor.commit_text();
                self.grab = self.grab_canvas(at);
                if self.editor.text.is_some() {
                    screen.window.set_ime_position(at);
                }
                screen.window.set_cursor(self.cursor());
                Outcome::Redraw
            }
        }
    }

    fn grab_canvas(&mut self, at: Point) -> Option<Grab> {
        let original = self.selection_rect();
        if self.editor.tool != Tool::Select {
            if original.contains(at) {
                match self.editor.press(at) {
                    Press::Drag => return Some(Grab::Annotation),
                    Press::BeginText => self.editor.text = Some(TextDraft::new(at)),
                }
            }
            return None;
        }
        let hit = geom::hit_test(original, at, HANDLE_SIZE * self.scale);
        if let Hit::Handle(handle) = hit {
            return Some(Grab::ResizeSelection { handle, original });
        }
        self.editor.press(at);
        if self.editor.selected.is_some() {
            Some(Grab::Annotation)
        } else {
            (hit == Hit::Inside).then_some(Grab::MoveSelection { from: at, original })
        }
    }

    fn left_released(&mut self, at: Point, screen: &Screen) -> Outcome {
        let Some(grab) = self.grab.take() else {
            return Outcome::Ignored;
        };
        self.mouse = at;
        self.editor.release();
        if let Grab::NewSelection(from) = grab {
            let clicked = (at.x - from.x).abs() <= MIN_DRAG && (at.y - from.y).abs() <= MIN_DRAG;
            self.selection = if clicked {
                self.hovered_window.map(|rect| Selection {
                    rect,
                    dragged: false,
                })
            } else {
                self.selection
                    .filter(|s| s.rect.w > MIN_DRAG && s.rect.h > MIN_DRAG)
            };
            if self.selection.is_some() {
                self.phase = Phase::Editing;
                if self.copy_only {
                    return self.export(Destination::Clipboard, screen);
                }
            }
        }
        screen.window.set_cursor(self.cursor());
        Outcome::Redraw
    }

    /// Acting on the press alone would let the release reach the window below.
    fn right_pressed(&mut self) -> Outcome {
        self.right_button_used =
            self.editor.text.take().is_some() || std::mem::take(&mut self.editor.color_open);
        if self.right_button_used {
            Outcome::Redraw
        } else {
            Outcome::Ignored
        }
    }

    fn right_released(&mut self, screen: &Screen) -> Outcome {
        if std::mem::take(&mut self.right_button_used) {
            return Outcome::Ignored;
        }
        match self.phase {
            Phase::LongCapture(_) => self.cancel_long_capture(screen),
            _ => Outcome::Finish(Action::Close),
        }
    }

    fn double_clicked(&mut self, at: Point, screen: &Screen) -> Outcome {
        let on_selection = self.is_editing()
            && self.editor.tool == Tool::Select
            && self.editor.text.is_none()
            && self.selection_rect().contains(at)
            && !self.is_on_controls(at);
        if on_selection {
            self.export(Destination::Clipboard, screen)
        } else {
            Outcome::Ignored
        }
    }

    fn scroll_panel(&mut self, at: Point, notches: f32) -> Outcome {
        let Some(layout) = self
            .panel_layout()
            .filter(|panel| panel.bounds.contains(at))
        else {
            return Outcome::Ignored;
        };
        let scale = self.scale;
        if let Some(panel) = &mut self.panel {
            let max = panel.content_height(scale) - layout.body.h;
            panel.scroll = geom::clamp(panel.scroll - notches * 36.0 * scale, 0.0, max);
        }
        Outcome::Redraw
    }

    fn key_pressed(&mut self, key: u32, modifiers: Modifiers, screen: &Screen) -> Outcome {
        let typing = self.editor.text.is_some();
        let scrolling = matches!(self.phase, Phase::LongCapture(_));
        let redraw_if = |changed: bool| {
            if changed {
                Outcome::Redraw
            } else {
                Outcome::Ignored
            }
        };
        match key {
            key::ESCAPE => {
                if self.editor.text.take().is_some() || std::mem::take(&mut self.editor.color_open)
                {
                    Outcome::Redraw
                } else if scrolling {
                    self.cancel_long_capture(screen)
                } else {
                    Outcome::Finish(Action::Close)
                }
            }
            key::ENTER if typing => {
                self.editor.commit_text();
                Outcome::Redraw
            }
            key::ENTER if !scrolling => self.export(Destination::Clipboard, screen),
            key::BACKSPACE if typing => self.edit_text(TextDraft::backspace),
            key::BACKSPACE | key::DELETE if !typing && self.is_editing() => {
                redraw_if(self.editor.delete_selected())
            }
            key::Z if modifiers.ctrl && !modifiers.shift => {
                redraw_if(self.editor.text.take().is_some() || self.editor.undo())
            }
            key::Z | key::Y if modifiers.ctrl && !typing => redraw_if(self.editor.redo()),
            key::C if modifiers.ctrl && !typing && !scrolling => {
                self.export(Destination::Clipboard, screen)
            }
            key::S if modifiers.ctrl && !typing && !scrolling => {
                self.export(save_destination(modifiers), screen)
            }
            _ => Outcome::Ignored,
        }
    }

    fn popup_clicked(&mut self, popup: &PopupLayout, at: Point) {
        if let Some(color) = toolbar::swatch_at(at, popup.swatches) {
            self.editor.stroke_argb = color;
            self.editor.color_open = false;
        } else if let Some(i) = popup.chips.iter().position(|chip| chip.contains(at)) {
            if self.editor.tool == Tool::Mosaic {
                self.editor.mosaic_block = MOSAIC_PRESETS[i];
            } else {
                self.editor.stroke_width = STROKE_PRESETS[i];
            }
        }
    }

    fn panel_clicked(&mut self, layout: &PanelLayout, at: Point, request: u64) -> Outcome {
        if layout.close.contains(at) {
            self.panel = None;
            self.pending = None;
            return Outcome::Redraw;
        }
        let (Some(panel), Some((translate, copy))) = (&mut self.panel, layout.actions) else {
            return Outcome::Ignored;
        };
        if copy.contains(at) {
            panel.title = if platform::copy_text(&panel.body) {
                "已复制"
            } else {
                "复制失败"
            };
            return Outcome::Redraw;
        }
        if translate.contains(at) {
            let text = std::mem::take(&mut panel.body);
            *panel = Panel::busy("翻译", "翻译中…");
            self.pending = Some(Pending {
                request,
                translate: true,
            });
            return Outcome::Request(Action::Translate { request, text });
        }
        Outcome::Ignored
    }

    fn item_clicked(
        &mut self,
        item: Item,
        modifiers: Modifiers,
        screen: &Screen,
        request: u64,
    ) -> Outcome {
        if self.editor.click_toolbar(item) {
            screen.window.set_cursor(self.cursor());
            return Outcome::Redraw;
        }
        match item {
            Item::Complete => self.export(Destination::Clipboard, screen),
            Item::Save => self.export(save_destination(modifiers), screen),
            Item::Cancel => Outcome::Finish(Action::Close),
            Item::Pin => match self.bake(screen) {
                Some((image, area)) => Outcome::Finish(Action::Pin {
                    image,
                    x: self.rect.x + area.x,
                    y: self.rect.y + area.y,
                }),
                None => Outcome::Redraw,
            },
            Item::LongCapture => self.start_long_capture(screen),
            Item::Ocr | Item::Translate => {
                let translate = item == Item::Translate;
                if self.panel.as_ref().is_some_and(|panel| panel.busy) {
                    return Outcome::Redraw;
                }
                let Some((image, _)) = self.bake(screen) else {
                    return Outcome::Redraw;
                };
                self.panel = Some(if translate {
                    Panel::busy("翻译", "识别并翻译中…")
                } else {
                    Panel::busy("文字识别", "识别中…")
                });
                self.pending = Some(Pending { request, translate });
                Outcome::Request(Action::Recognize { request, image })
            }
            // Everything else was handled by the session.
            _ => Outcome::Ignored,
        }
    }

    /// Reads the highlighted area with all annotations drawn into it.
    fn bake(&mut self, screen: &Screen) -> Option<(Image, IRect)> {
        self.editor.commit_text();
        let area = self.area()?;
        let mut image = self.frame.read(area)?;
        let origin = Point::new(area.x as f32, area.y as f32);
        Canvas::new(&mut image.bgra, image.width).draw(
            &self.editor.elements,
            origin,
            |text, size, color| screen.renderer.rasterize_text(text, size, color),
        );
        Some((image, area))
    }

    fn export(&mut self, destination: Destination, screen: &Screen) -> Outcome {
        match self.bake(screen) {
            Some((image, _)) => Outcome::Finish(Action::Export(Export { image, destination })),
            None => Outcome::Redraw,
        }
    }
}

fn save_destination(modifiers: Modifiers) -> Destination {
    if modifiers.shift {
        Destination::ChosenFile
    } else {
        Destination::File
    }
}

fn focus_area(area: IRect, window: &Window) {
    platform::focus_window_under(area.x + area.w / 2, area.y + area.h / 2, window.hwnd());
}

/// Scrolling capture
impl Shot {
    fn start_long_capture(&mut self, screen: &Screen) -> Outcome {
        if self.panel.as_ref().is_some_and(|panel| panel.busy) {
            return Outcome::Redraw;
        }
        self.editor.commit_text();
        let Some(selected) = self.area() else {
            return Outcome::Redraw;
        };
        let area = selected.offset(self.rect.x, self.rect.y);
        let monitors = screen.capturer.monitors();
        let monitor = monitors.iter().find(|monitor| monitor.rect.contains(area));
        // From now on, what is below the overlay is captured.
        screen.window.exclude_from_capture();
        let live = monitor.and_then(|monitor| screen.capturer.open_live(monitor));
        // The first grab decides whether the fast way works at all.
        let first = live.as_ref().and_then(|live| live.grab(area));
        let live = live.filter(|_| first.is_some());
        let first = first.or_else(|| grab_screen(&screen.capturer, area));
        let stitcher =
            first.and_then(|first| Stitcher::new(first.bgra, first.width, longcapture::MAX_HEIGHT));
        let Some(stitcher) = stitcher else {
            screen.window.clear_cut_out();
            self.panel = Some(Panel::done("长截图失败", "首帧捕获失败"));
            return Outcome::Redraw;
        };
        let capture = LongCapture {
            stitcher,
            live,
            area,
            full: false,
            status: "滚动页面以继续截图".into(),
        };
        self.panel = None;
        self.editor.color_open = false;
        // The page below shows through and gets the wheel; only the bar stays clickable.
        let bar = outer_pixels(self.long_capture_bar(&capture.status).bounds);
        screen.window.cut_out(hole_beside_bar(selected, bar), bar);
        focus_area(area, &screen.window);
        screen
            .window
            .start_timer(LONG_CAPTURE_TIMER, LONG_CAPTURE_INTERVAL_MS);
        self.phase = Phase::LongCapture(Box::new(capture));
        Outcome::Redraw
    }

    fn poll_long_capture(&mut self, screen: &Screen) -> Outcome {
        let Phase::LongCapture(capture) = &mut self.phase else {
            return Outcome::Ignored;
        };
        if capture.full {
            return Outcome::Ignored;
        }
        let frame = match &capture.live {
            Some(live) => live.grab(capture.area),
            None => grab_screen(&screen.capturer, capture.area),
        };
        let Some(frame) = frame else {
            return Outcome::Ignored;
        };
        match capture.stitcher.push(&frame.bgra) {
            Progress::Unchanged => return Outcome::Ignored,
            Progress::Full => {
                capture.full = true;
                capture.status = "已达最大高度".into();
            }
            Progress::Extended => {
                let (segments, height) = (capture.stitcher.segments(), capture.stitcher.height());
                capture.status = format!("已捕获 {segments} 段 · 共 {height} px");
            }
        }
        Outcome::Redraw
    }

    fn finish_long_capture(&mut self) -> Outcome {
        match std::mem::replace(&mut self.phase, Phase::Editing) {
            Phase::LongCapture(capture) => Outcome::Finish(Action::Export(Export {
                image: capture.stitcher.finish(),
                destination: Destination::ClipboardAndFile,
            })),
            _ => Outcome::Ignored,
        }
    }

    fn cancel_long_capture(&mut self, screen: &Screen) -> Outcome {
        self.phase = Phase::Editing;
        screen.window.stop_timer(LONG_CAPTURE_TIMER);
        screen.window.clear_cut_out();
        Outcome::Redraw
    }
}

/// Captures everything to get an area that no single monitor contains.
fn grab_screen(capturer: &Capturer, area: IRect) -> Option<Image> {
    let frame = capturer.capture()?;
    let rect = frame.rect();
    if rect.contains(area) {
        frame.read(area.offset(-rect.x, -rect.y))
    } else {
        None
    }
}

/// Drawing
impl Shot {
    fn draw(&self, list: &mut DrawList) {
        let highlighted = self.highlighted();
        list.dim_except(highlighted.unwrap_or_default(), DIM);
        if let Some(rect) = highlighted {
            let elapsed = self.opened.elapsed().as_secs_f32();
            list.marching_ants(rect, elapsed, self.scale, theme::WHITE);
        }
        match &self.phase {
            Phase::Selecting => {
                self.draw_position(list);
                self.draw_magnifier(list);
            }
            Phase::Editing => {
                let selection = self.selection_rect();
                self.draw_handles(list);
                list.push_clip(selection, 0.0);
                self.preview.draw(list, Point::default());
                ui::draw_text_draft(list, &self.editor, Point::default());
                list.pop_clip();
                self.draw_position(list);
                self.draw_toolbar(list);
                self.draw_popup(list);
                self.draw_panel(list);
            }
            Phase::LongCapture(capture) => self.draw_long_capture_bar(list, &capture.status),
        }
    }

    fn draw_handles(&self, list: &mut DrawList) {
        let side = 7.0 * self.scale;
        for handle in Handle::ALL {
            let at = handle.position(self.selection_rect());
            let square = Rect::new(at.x - side / 2.0, at.y - side / 2.0, side, side);
            list.fill_rect(square, 0.0, theme::WHITE);
            list.stroke_rect(square, 0.0, 1.0, DARK_PILL);
        }
    }

    /// Position and size of the highlighted area, or the position of the cursor.
    fn draw_position(&self, list: &mut DrawList) {
        let s = self.scale;
        // Without anything highlighted, the magnifier shows the position.
        let Some(r) = self.highlighted() else {
            return;
        };
        let above = r.y - 26.0 * s;
        let y = if above >= 4.0 * s {
            above
        } else {
            r.y + 4.0 * s
        };
        let label = format!("X:{:.0} Y:{:.0}  {:.0}x{:.0}", r.x, r.y, r.w, r.h);
        let at = Point::new((r.x + 4.0 * s).max(4.0), y);
        let pill = Rect::new(at.x, at.y, (label.len() as f32 * 7.5 + 14.0) * s, 22.0 * s);
        list.fill_rect(pill, 4.0 * s, DARK_PILL);
        let inner = Rect::new(pill.x + 6.0 * s, pill.y, pill.w - 12.0 * s, pill.h);
        list.text(
            inner,
            &label,
            12.0 * s,
            theme::WHITE,
            text::MIDDLE | text::MONO,
        );
    }

    /// Beside the cursor, on whichever side there is room.
    fn draw_magnifier(&self, list: &mut DrawList) {
        let s = self.scale;
        let size = 150.0 * s;
        let with_label = size + 30.0 * s;
        let distance = 14.0 * s;
        let monitor = self.monitor();
        let beside = |at: f32, size: f32, start: f32, end: f32| {
            let after = at + distance;
            let position = if after + size <= end {
                after
            } else {
                at - distance - size
            };
            position.max(start)
        };
        let x = beside(self.mouse.x, size, monitor.x, monitor.right());
        let y = beside(self.mouse.y, with_label, monitor.y, monitor.bottom());
        list.magnifier(Rect::new(x, y, size, size), self.mouse, 10.0 * s);
    }

    fn draw_toolbar(&self, list: &mut DrawList) {
        let Some(bar) = self.toolbar() else {
            return;
        };
        ui::draw_surface(list, bar, SHADOW, self.scale);
        ui::draw_toolbar_items(
            list,
            bar,
            &self.items,
            &self.editor,
            self.hovered_item,
            self.scale,
        );
        if !self.editor.color_open
            && let Some(index) = self
                .items
                .iter()
                .position(|item| Some(*item) == self.hovered_item)
        {
            let button = toolbar::item_rect(bar, index, self.items.len());
            self.draw_tooltip(list, bar, button, self.items[index].label());
        }
    }

    fn draw_tooltip(&self, list: &mut DrawList, bar: Rect, button: Rect, label: &str) {
        let s = self.scale;
        let monitor = self.monitor().inset(4.0 * s);
        let (w, h) = ((label.chars().count() as f32 * 13.0 + 14.0) * s, 24.0 * s);
        let above = bar.y - 6.0 * s - h;
        let y = if above >= monitor.y {
            above
        } else {
            bar.bottom() + 6.0 * s
        };
        let x = geom::clamp(button.center().x - w / 2.0, monitor.x, monitor.right() - w);
        let tip = Rect::new(x, y, w, h);
        list.fill_rect(tip, 6.0 * s, theme::SURFACE);
        list.stroke_rect(tip, 6.0 * s, 1.0, theme::BORDER);
        list.text(
            tip,
            label,
            12.0 * s,
            theme::PRIMARY_FG,
            text::CENTER | text::MIDDLE,
        );
    }

    fn draw_popup(&self, list: &mut DrawList) {
        let Some(popup) = self.popup() else {
            return;
        };
        let s = self.scale;
        ui::draw_surface(list, popup.bounds, SHADOW, s);
        ui::draw_swatches(list, popup.swatches, self.editor.stroke_argb, None, s);
        for (i, chip) in popup.chips.into_iter().enumerate() {
            let (label, active) = if self.editor.tool == Tool::Mosaic {
                let size = MOSAIC_PRESETS[i];
                (format!("{size}px"), size == self.editor.mosaic_block)
            } else {
                let width = STROKE_PRESETS[i];
                (
                    format!("{width}px"),
                    (width - self.editor.stroke_width).abs() < 0.5,
                )
            };
            let (background, color) = if active {
                (theme::ACTIVE_BG, theme::ACCENT)
            } else {
                (theme::ELEVATED_SURFACE, theme::PRIMARY_FG)
            };
            ui::draw_chip(list, chip, &label, background, color, s);
        }
    }

    fn draw_panel(&self, list: &mut DrawList) {
        let (Some(panel), Some(layout)) = (&self.panel, self.panel_layout()) else {
            return;
        };
        let s = self.scale;
        ui::draw_surface(list, layout.bounds, SHADOW, s);
        let inner = layout.bounds.inset(PANEL_PADDING * s);
        let title = Rect::new(inner.x, inner.y, inner.w - 26.0 * s, PANEL_TITLE_HEIGHT * s);
        list.text(
            title,
            panel.title,
            12.0 * s,
            theme::SECONDARY_FG,
            text::MIDDLE | text::BOLD,
        );
        list.icon(
            layout.close.inset(4.0 * s),
            Icon::Close,
            theme::SECONDARY_FG,
        );
        list.push_clip(layout.body, 0.0);
        let content = Rect {
            y: layout.body.y - panel.scroll,
            h: panel.content_height(s).max(4096.0 * s),
            ..layout.body
        };
        list.text(
            content,
            &panel.body,
            13.0 * s,
            theme::PRIMARY_FG,
            text::WRAP,
        );
        list.pop_clip();
        if let Some((translate, copy)) = layout.actions {
            ui::draw_chip(
                list,
                translate,
                "翻译",
                theme::ELEVATED_SURFACE,
                theme::PRIMARY_FG,
                s,
            );
            ui::draw_chip(list, copy, "复制", theme::ACTIVE_BG, theme::ACCENT, s);
        }
    }

    fn draw_long_capture_bar(&self, list: &mut DrawList, status: &str) {
        let s = self.scale;
        let bar = self.long_capture_bar(status);
        ui::draw_surface(list, bar.bounds, SHADOW, s);
        let left = bar.bounds.x + 12.0 * s;
        let label = Rect::new(
            left,
            bar.bounds.y,
            bar.finish.x - left - 8.0 * s,
            bar.bounds.h,
        );
        list.text(
            label,
            status,
            12.0 * s,
            theme::PRIMARY_FG,
            text::MIDDLE | text::ELLIPSIS,
        );
        ui::draw_chip(list, bar.finish, "完成", theme::ACCENT, theme::WHITE, s);
        ui::draw_chip(
            list,
            bar.cancel,
            "取消",
            theme::ACTIVE_BG,
            theme::PRIMARY_FG,
            s,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::document::Shape;
    use crate::render::WindowKind;

    #[test]
    fn bar_stays_out_of_the_hole() {
        let hole = IRect::new(0, 0, 1920, 1080);
        let cut = |y: i32| hole_beside_bar(hole, IRect::new(500, y, 300, 44));
        assert_eq!(cut(1088), hole);
        assert_eq!(cut(0), IRect::from_edges(0, 44, 1920, 1080));
        assert_eq!(cut(1036), IRect::from_edges(0, 0, 1920, 1036));
        let low = IRect::new(0, 100, 200, 20);
        assert!(hole_beside_bar(low, IRect::new(0, 90, 200, 44)).h >= 0);
    }

    #[test]
    fn another_device_can_take_over() {
        let mut f = Fixture::new();
        f.open_and_select();
        let capturer = Capturer::new().unwrap();
        let renderer = Renderer::new(capturer.device()).unwrap();
        assert!(f.overlay.replace_device(capturer, renderer));
        assert!(!f.overlay.is_open());
        f.open_and_select();
        assert_export(f.key(key::C, true), Destination::Clipboard);
    }

    #[test]
    fn panel_height_follows_the_text() {
        let height = |text: &str| Panel::done("", text).content_height(1.0);
        assert_eq!(height("one line"), 27.0);
        assert_eq!(height("a\nb\nc"), 65.0);
        assert_eq!(height(&"字".repeat(45)), 65.0);
    }

    /// An overlay over the real screen with one snap window at (50, 50) of the frame.
    struct Fixture {
        overlay: Overlay,
        origin: (i32, i32),
        settings: ScreenshotConfig,
    }

    const SNAP: IRect = IRect::new(50, 50, 300, 200);

    impl Fixture {
        fn new() -> Self {
            let capturer = Capturer::new().unwrap();
            let renderer = Renderer::new(capturer.device()).unwrap();
            Self {
                overlay: Overlay::new(capturer, renderer).unwrap(),
                origin: (0, 0),
                settings: ScreenshotConfig::default(),
            }
        }

        fn open(&mut self, copy_only: bool) {
            let frame = self.overlay.screen.capturer.capture().unwrap();
            let rect = frame.rect();
            self.origin = (rect.x, rect.y);
            let windows = [SNAP.offset(rect.x, rect.y)];
            assert!(
                self.overlay
                    .open(frame, &windows, &self.settings, copy_only)
            );
        }

        /// Opens the overlay and selects the snap window.
        fn open_and_select(&mut self) {
            self.open(false);
            assert!(self.click(120.0, 120.0).is_none());
            assert!(self.shot().is_editing());
        }

        fn shot(&mut self) -> &mut Shot {
            self.overlay.shot.as_mut().unwrap()
        }

        fn send(&mut self, input: Input) -> Option<Action> {
            self.overlay.handle(Event {
                window: self.overlay.screen.window.id(),
                kind: WindowKind::Overlay,
                input,
            })
        }

        fn key(&mut self, key: u32, ctrl: bool) -> Option<Action> {
            let modifiers = Modifiers {
                ctrl,
                ..Modifiers::default()
            };
            self.send(Input::KeyDown { key, modifiers })
        }

        fn drag(&mut self, from: (f32, f32), to: (f32, f32)) -> Option<Action> {
            let (from, to) = (Point::new(from.0, from.1), Point::new(to.0, to.1));
            let (button, modifiers) = (Button::Left, Modifiers::default());
            self.send(Input::MouseMove {
                at: from,
                modifiers,
            });
            let pressed = self.send(Input::MouseDown {
                at: from,
                button,
                modifiers,
            });
            if pressed.is_some() || !self.overlay.is_open() {
                return pressed;
            }
            self.send(Input::MouseMove { at: to, modifiers });
            self.send(Input::MouseUp { at: to, button })
        }

        fn click(&mut self, x: f32, y: f32) -> Option<Action> {
            self.drag((x, y), (x, y))
        }

        fn click_item(&mut self, item: Item) -> Option<Action> {
            let shot = self.shot();
            let index = shot.items.iter().position(|i| *i == item).unwrap();
            let button = toolbar::item_rect(shot.toolbar().unwrap(), index, shot.items.len());
            let at = button.center();
            self.click(at.x, at.y)
        }
    }

    #[track_caller]
    fn assert_export(action: Option<Action>, destination: Destination) -> Image {
        match action {
            Some(Action::Export(export)) if export.destination == destination => export.image,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn selecting_annotating_and_copying() {
        let mut f = Fixture::new();
        f.open_and_select();
        f.click_item(Item::Rect);
        f.drag((80.0, 80.0), (200.0, 160.0));
        assert_eq!(f.shot().editor.elements.len(), 1);

        f.click_item(Item::Text);
        f.click(100.0, 100.0);
        assert!(f.shot().editor.text.is_some());
        f.send(Input::ImePreedit("zhong".into()));
        f.send(Input::ImeCommit("中".into()));
        f.send(Input::Char {
            char: 'A',
            modifiers: Modifiers::default(),
        });
        f.key(key::ENTER, false);
        let Shape::Text { text, .. } = &f.shot().editor.elements[1].shape else {
            panic!();
        };
        assert_eq!(text, "中A");
        f.key(key::Z, true);
        assert_eq!(f.shot().editor.elements.len(), 1);

        // With a drawing tool a double click draws, with the selection tool it finishes.
        let double_click = Input::DoubleClick {
            at: Point::new(150.0, 120.0),
            button: Button::Left,
        };
        f.click_item(Item::Pen);
        assert!(f.send(double_click.clone()).is_none());
        f.click_item(Item::Select);
        let image = assert_export(f.send(double_click), Destination::Clipboard);
        assert_eq!((image.width, image.height), (300, 200));
        assert!(!f.overlay.is_open() && !f.overlay.screen.window.is_visible());
        // The top edge of the drawn rectangle, relative to the selection.
        assert_eq!(image.pixels()[30 * 300 + 100], [0x3C, 0x3C, 0xFA, 0xFF]);
    }

    #[test]
    fn selections_by_hand_include_the_last_pixel() {
        let mut f = Fixture::new();
        f.open(true);
        let image = assert_export(f.drag((40.0, 40.0), (120.0, 100.0)), Destination::Clipboard);
        assert_eq!((image.width, image.height), (81, 61));

        // Too thin to be meant.
        f.open(false);
        f.drag((10.0, 10.0), (50.0, 12.0));
        assert!(f.overlay.is_open() && f.shot().selection.is_none());
        assert!(!f.shot().is_editing());
        assert!(matches!(f.key(key::ESCAPE, false), Some(Action::Close)));
    }

    #[test]
    fn moving_and_resizing_the_selection() {
        let mut f = Fixture::new();
        f.open_and_select();
        f.drag((200.0, 150.0), (210.0, 170.0));
        assert_eq!(
            f.shot().selection_rect(),
            Rect::new(60.0, 70.0, 300.0, 200.0)
        );
        f.drag((360.0, 270.0), (460.0, 300.0));
        assert_eq!(
            f.shot().selection_rect(),
            Rect::new(60.0, 70.0, 400.0, 230.0)
        );
    }

    #[test]
    fn text_is_recognised_and_then_translated() {
        let mut f = Fixture::new();
        f.open_and_select();
        let Some(Action::Recognize { request, image }) = f.click_item(Item::Translate) else {
            panic!();
        };
        assert_eq!((image.width, image.height), (300, 200));
        assert!(f.click_item(Item::Ocr).is_none(), "one request at a time");
        assert!(
            f.overlay
                .text_recognized(request + 1000, Ok("stale".into()))
                .is_none()
        );
        let action = f.overlay.text_recognized(request, Ok("Hello".into()));
        assert!(matches!(action, Some(Action::Translate { text, .. }) if text == "Hello"));
        f.overlay.text_translated(request, Ok("你好".into()));
        assert_eq!(f.shot().panel.as_ref().unwrap().body, "你好");

        // The button in the panel translates what is shown there.
        let (translate, _) = f.shot().panel_layout().unwrap().actions.unwrap();
        let at = translate.center();
        let Some(Action::Translate { request, text }) = f.click(at.x, at.y) else {
            panic!();
        };
        assert_eq!(text, "你好");
        // Closing the panel cancels it.
        let close = f.shot().panel_layout().unwrap().close.center();
        f.click(close.x, close.y);
        f.overlay.text_translated(request, Ok("Hello".into()));
        assert!(f.shot().panel.is_none());
        f.overlay.close();
        assert!(
            f.overlay
                .text_recognized(request, Ok("late".into()))
                .is_none()
        );
    }

    #[test]
    fn popup_opens_closes_and_changes_the_stroke() {
        let mut f = Fixture::new();
        f.open_and_select();
        f.click_item(Item::Color);
        let popup = f.shot().popup().unwrap();
        let chip = popup.chips[4].center();
        f.click(chip.x, chip.y);
        assert_eq!(f.shot().editor.stroke_width, 12.0);
        assert!(f.shot().editor.color_open);
        let swatch = Point::new(popup.swatches.x, popup.swatches.center().y);
        let scale = f.shot().scale;
        f.click(swatch.x + 45.0 * scale, swatch.y);
        assert_eq!(f.shot().editor.stroke_argb, theme::SWATCHES[1]);
        assert!(!f.shot().editor.color_open);
        f.click_item(Item::Color);
        f.click_item(Item::Color);
        assert!(!f.shot().editor.color_open);
    }

    /// Other tests put windows on the screen too, so it only runs on request.
    #[test]
    #[ignore = "needs the screen to itself"]
    fn captures_never_show_the_overlay() {
        const BLUE: [u8; 4] = [200, 60, 20, 255];
        let mut f = Fixture::new();
        let frame = f.overlay.screen.capturer.capture().unwrap().rect();
        // Something still below the overlay, larger than the selection.
        let mut pins = crate::pin::Pins::new(f.overlay.screen.renderer.clone());
        let below = Image {
            bgra: BLUE.repeat(500 * 400),
            width: 500,
            height: 400,
        };
        assert!(pins.add(below, frame.x, frame.y));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let is_clean = |image: &Image| image.pixels().iter().all(|pixel| *pixel == BLUE);
        for _ in 0..3 {
            f.open_and_select();
            f.click_item(Item::Rect);
            f.drag((100.0, 100.0), (250.0, 200.0));
            std::thread::sleep(std::time::Duration::from_millis(30));
            f.click_item(Item::LongCapture);
            let Phase::LongCapture(capture) = &mut f.shot().phase else {
                panic!();
            };
            let stitcher = Stitcher::new(vec![0; 4], 1, 1).unwrap();
            let first = std::mem::replace(&mut capture.stitcher, stitcher).finish();
            assert!(is_clean(&first), "long capture");
            f.key(key::ESCAPE, false);
            std::thread::sleep(std::time::Duration::from_millis(30));

            f.overlay.close();
            let next = f.overlay.screen.capturer.capture().unwrap();
            assert!(is_clean(&next.read(SNAP).unwrap()), "next screenshot");
        }
    }

    #[test]
    fn long_capture_can_be_cancelled_and_finished() {
        let mut f = Fixture::new();
        f.open_and_select();
        f.click_item(Item::LongCapture);
        assert!(matches!(f.shot().phase, Phase::LongCapture(_)));
        f.send(Input::Timer(LONG_CAPTURE_TIMER));
        f.key(key::ESCAPE, false);
        assert!(f.shot().is_editing());

        f.click_item(Item::LongCapture);
        // Without a live stream, whole screenshots are taken instead.
        if let Phase::LongCapture(capture) = &mut f.shot().phase {
            capture.live = None;
        }
        f.send(Input::Timer(LONG_CAPTURE_TIMER));
        let shot = f.shot();
        let Phase::LongCapture(capture) = &shot.phase else {
            panic!();
        };
        let finish = shot.long_capture_bar(&capture.status).finish.center();
        let image = assert_export(f.click(finish.x, finish.y), Destination::ClipboardAndFile);
        assert!(image.width == 300 && image.height >= 200);
    }

    #[test]
    fn pins_know_their_place_on_the_screen() {
        let mut f = Fixture::new();
        f.open_and_select();
        let Some(Action::Pin { image, x, y }) = f.click_item(Item::Pin) else {
            panic!();
        };
        assert_eq!((x, y), (f.origin.0 + 50, f.origin.1 + 50));
        assert_eq!((image.width, image.height), (300, 200));
    }

    #[test]
    fn right_button_first_discards_text() {
        let mut f = Fixture::new();
        f.open_and_select();
        f.click_item(Item::Text);
        f.click(100.0, 100.0);
        let (at, button) = (Point::new(100.0, 100.0), Button::Right);
        for expected in [false, true] {
            f.send(Input::MouseDown {
                at,
                button,
                modifiers: Modifiers::default(),
            });
            let action = f.send(Input::MouseUp { at, button });
            assert_eq!(matches!(action, Some(Action::Close)), expected);
        }
    }
}
