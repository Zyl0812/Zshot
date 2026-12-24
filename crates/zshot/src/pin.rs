//! Images pinned to the screen: moved, zoomed, stitched into groups and annotated.

use crate::config::ScreenshotConfig;
use crate::editor::document::{Press, Session, TextDraft, Tool};
use crate::editor::pin_layout::{self, PreciseRect, Side, Tile, TileImage, ZOOM_STEP};
use crate::editor::theme;
use crate::editor::toolbar::{self, Item, PinToolbarLayout};
use crate::geom::{IRect, Point, Rect};
use crate::image::Image;
use crate::platform;
use crate::render::{
    self, Button, Cursor, DrawList, Event, Icon, Input, Modifiers, Renderer, Texture, Window,
    WindowId, WindowKind, key,
};
use crate::ui::{self, Destination, Export, Preview, Shadow};

const CORNER_RADIUS: f32 = 6.0;
/// Smaller pins, in logical pixels, show no buttons.
const MIN_SIDE_FOR_BUTTONS: f32 = 48.0;
const BUTTON_BACKGROUND: u32 = 0x8C00_0000;
const CLOSE_HOVERED: u32 = 0xE6E0_4038;
const STITCH_HOVERED: u32 = 0xF228_A858;
const BORDER: u32 = 0xB3FF_FFFF;
/// The toolbar window has little room around the bar.
const TOOLBAR_SHADOW: Shadow = Shadow {
    blur: 6.0,
    offset: 2.0,
};

/// The round buttons on a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PinButton {
    Close,
    /// Joins the pin to the one it sticks to.
    Stitch,
}

/// Where a pin sticks to another one without being joined to it yet.
#[derive(Clone, Copy, Debug)]
struct PendingStitch {
    target: u64,
    side: Side,
}

struct Pin {
    id: u64,
    /// Pins with the same group move, zoom and close together.
    group: u64,
    image: Image,
    texture: Texture,
    zoom: f64,
    rect: PreciseRect,
    pending: Option<PendingStitch>,
    /// While dragging: the cursor relative to the window.
    drag: Option<(i32, i32)>,
    /// Whether the left button is drawing an annotation.
    drawing: bool,
    pressed_button: Option<PinButton>,
    hovered_button: Option<PinButton>,
    window: Window,
}

impl Pin {
    fn tile(&self) -> TileImage<'_> {
        TileImage {
            rect: self.rect,
            image: &self.image,
            zoom: self.zoom,
        }
    }
}

/// The annotations being drawn on a group of pins.
struct Edit {
    group: u64,
    session: Session,
    preview: Preview,
    /// The group as it looks on the screen, starting at `origin`.
    backdrop: Image,
    origin: (i32, i32),
    items: Vec<Item>,
    hovered_item: Option<Item>,
    hovered_swatch: Option<u32>,
    toolbar: Option<Window>,
}

impl Edit {
    fn is_toolbar(&self, window: WindowId) -> bool {
        self.toolbar
            .as_ref()
            .is_some_and(|toolbar| toolbar.id() == window)
    }

    /// The bar and the swatches in physical pixels of the toolbar window.
    fn toolbar_layout(&self, scale: f32) -> (Rect, Rect) {
        let layout = PinToolbarLayout::new(self.items.len());
        let color = self
            .items
            .iter()
            .position(|item| *item == Item::Color)
            .unwrap_or_default();
        let scaled = |r: Rect| Rect::new(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
        (
            scaled(layout.bar),
            scaled(layout.swatches(color, self.items.len())),
        )
    }

    fn draw_toolbar(&self, list: &mut DrawList) {
        let Some(window) = &self.toolbar else {
            return;
        };
        let scale = window.scale();
        let (bar, swatches) = self.toolbar_layout(scale);
        list.clear();
        ui::draw_surface(list, bar, TOOLBAR_SHADOW, scale);
        ui::draw_toolbar_items(
            list,
            bar,
            &self.items,
            &self.session,
            self.hovered_item,
            scale,
        );
        if self.session.color_open {
            ui::draw_surface(list, swatches, TOOLBAR_SHADOW, scale);
            let selected = self.session.stroke_argb;
            ui::draw_swatches(list, swatches, selected, self.hovered_swatch, scale);
        }
        let on_button = self.hovered_item.is_some() || self.hovered_swatch.is_some();
        window.set_cursor(if on_button {
            Cursor::Hand
        } else {
            Cursor::Arrow
        });
        window.present(list, false);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuCommand {
    Copy,
    Save,
    Annotate,
    FinishEdit,
    CancelEdit,
    Stitch,
    Detach,
    ActualSize,
    Close,
    CloseAll,
}

/// What decides which commands the menu offers.
#[derive(Clone, Copy, Debug, Default)]
struct MenuState {
    editing: bool,
    pending: bool,
    grouped: bool,
    zoomed: bool,
}

fn menu_items(state: MenuState) -> Vec<Option<(MenuCommand, &'static str)>> {
    let mut items = vec![
        Some((MenuCommand::Copy, "复制\tCtrl+C")),
        Some((MenuCommand::Save, "保存\tCtrl+S")),
        None,
    ];
    if state.editing {
        items.push(Some((MenuCommand::FinishEdit, "完成标注\tEnter")));
        items.push(Some((MenuCommand::CancelEdit, "取消标注\tEsc")));
    } else {
        items.push(Some((MenuCommand::Annotate, "标注\tCtrl+E")));
        if state.pending {
            items.push(Some((MenuCommand::Stitch, "确认拼接\tEnter")));
        }
        if state.grouped {
            items.push(Some((MenuCommand::Detach, "从组中拆开\tCtrl+D")));
        }
        if state.zoomed {
            items.push(Some((MenuCommand::ActualSize, "实际大小")));
        }
    }
    items.push(None);
    items.push(Some((MenuCommand::Close, "关闭\tEsc")));
    items.push(Some((MenuCommand::CloseAll, "关闭全部钉图")));
    items
}

/// All pins on the screen.
pub struct Pins {
    renderer: Renderer,
    pins: Vec<Pin>,
    edits: Vec<Edit>,
    /// Ids of pins and groups.
    next_id: u64,
    list: DrawList,
}

impl Pins {
    pub fn new(renderer: Renderer) -> Self {
        Self {
            renderer,
            pins: Vec::new(),
            edits: Vec::new(),
            next_id: 1,
            list: DrawList::default(),
        }
    }

    /// Moves everything to another graphics device. Annotations in progress are kept.
    pub fn replace_device(&mut self, renderer: Renderer) {
        self.pins.retain_mut(|pin| {
            let texture = renderer.upload(&pin.image);
            let window = renderer.create_pin(pin.rect.rounded());
            let (Some(texture), Some(window)) = (texture, window) else {
                return false;
            };
            (pin.texture, pin.window) = (texture, window);
            // The old window had the mouse.
            (pin.drag, pin.drawing, pin.pressed_button) = (None, false, None);
            true
        });
        for edit in &mut self.edits {
            edit.session.release();
            let place = edit.toolbar.as_ref().and_then(Window::rect);
            edit.toolbar = place.and_then(|rect| renderer.create_pin_toolbar(rect));
        }
        self.renderer = renderer;
        (0..self.pins.len()).for_each(|index| self.redraw(index));
        self.edits
            .iter()
            .for_each(|edit| edit.draw_toolbar(&mut self.list));
    }

    pub fn len(&self) -> usize {
        self.pins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    pub fn owns_hwnd(&self, hwnd: u64) -> bool {
        let toolbars = self.edits.iter().filter_map(|edit| edit.toolbar.as_ref());
        self.pins
            .iter()
            .map(|pin| &pin.window)
            .chain(toolbars)
            .any(|w| w.hwnd() == hwnd)
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Pins an image with its top left corner at a point of the screen.
    pub fn add(&mut self, image: Image, x: i32, y: i32) -> bool {
        let rect = IRect::new(x, y, image.width as i32, image.height as i32);
        let Some(texture) = self.renderer.upload(&image) else {
            return false;
        };
        let Some(window) = self.renderer.create_pin(rect) else {
            return false;
        };
        let id = self.new_id();
        self.pins.push(Pin {
            id,
            group: id,
            image,
            texture,
            zoom: 1.0,
            rect: rect.into(),
            pending: None,
            drag: None,
            drawing: false,
            pressed_button: None,
            hovered_button: None,
            window,
        });
        self.redraw(self.pins.len() - 1);
        true
    }

    pub fn close_all(&mut self) {
        self.edits.clear();
        self.pins.clear();
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.pins.iter().position(|pin| pin.id == id)
    }

    fn group(&self, group: u64) -> impl Iterator<Item = &Pin> + Clone {
        self.pins.iter().filter(move |pin| pin.group == group)
    }

    fn edit(&self, group: u64) -> Option<&Edit> {
        self.edits.iter().find(|edit| edit.group == group)
    }

    fn edit_mut(&mut self, group: u64) -> Option<&mut Edit> {
        self.edits.iter_mut().find(|edit| edit.group == group)
    }

    /// Returns an image that the user wants to have.
    pub fn handle(&mut self, event: Event, settings: &ScreenshotConfig) -> Option<Export> {
        if event.kind == WindowKind::PinToolbar {
            let index = self
                .edits
                .iter()
                .position(|edit| edit.is_toolbar(event.window))?;
            self.toolbar_input(index, event.input);
            return None;
        }
        let index = self
            .pins
            .iter()
            .position(|pin| pin.window.id() == event.window)?;
        let group = self.pins[index].group;
        match event.input {
            Input::MouseDown {
                at,
                button: Button::Left,
                ..
            } => self.pressed(index, at),
            Input::MouseMove { at, modifiers } => self.mouse_moved(index, at, modifiers),
            Input::MouseUp { at, button } => match button {
                Button::Left => self.released(index, at),
                Button::Right => return self.right_released(index, settings),
                Button::Middle => {}
            },
            Input::DoubleClick {
                button: Button::Left,
                ..
            } => {
                if self.edit(group).is_none() && self.pins[index].pressed_button.is_none() {
                    self.close_group(group);
                }
            }
            Input::Wheel { at, notches } => {
                if self.edit(group).is_none() {
                    let window = self.pins[index].rect.rounded();
                    let (x, y) = (
                        window.x + at.x.round() as i32,
                        window.y + at.y.round() as i32,
                    );
                    self.zoom_group(index, x, y, ZOOM_STEP.powf(notches.into()));
                }
            }
            Input::KeyDown { key, modifiers } => {
                return self.key_pressed(index, key, modifiers, settings);
            }
            Input::Char { char, modifiers } if !modifiers.ctrl => {
                self.edit_text(group, |draft| draft.insert(char.encode_utf8(&mut [0; 4])));
            }
            Input::ImePreedit(text) => self.edit_text(group, |draft| draft.compose(text)),
            Input::ImeCommit(text) => self.edit_text(group, |draft| draft.insert(&text)),
            Input::Close => self.close_group(group),
            _ => {}
        }
        None
    }
}

/// Drawing
impl Pins {
    fn redraw_group(&mut self, group: u64) {
        if let Some(edit) = self.edits.iter_mut().find(|edit| edit.group == group) {
            let backdrop = &edit.backdrop;
            let (width, height) = (backdrop.width as i32, backdrop.height as i32);
            edit.preview.update(&edit.session, width, height, |region| {
                crop(backdrop, region)
            });
        }
        for index in 0..self.pins.len() {
            if self.pins[index].group == group {
                self.redraw(index);
            }
        }
        if let Some(edit) = self.edits.iter().find(|edit| edit.group == group) {
            edit.draw_toolbar(&mut self.list);
        }
    }

    fn redraw(&mut self, index: usize) {
        let mut list = std::mem::take(&mut self.list);
        list.clear();
        self.draw(index, &mut list);
        self.pins[index].window.present(&list, false);
        self.list = list;
    }

    fn draw(&self, index: usize, list: &mut DrawList) {
        let pin = &self.pins[index];
        let scale = pin.window.scale();
        let window = pin.rect.rounded();
        let bounds = Rect::new(0.0, 0.0, window.w as f32, window.h as f32);
        let radius = CORNER_RADIUS * scale;
        list.push_clip(bounds, radius);
        list.image(bounds, &pin.texture);
        let edit = self.edit(pin.group);
        let cursor = if let Some(edit) = edit {
            let offset = Point::new(
                (edit.origin.0 - window.x) as f32,
                (edit.origin.1 - window.y) as f32,
            );
            edit.preview.draw(list, offset);
            ui::draw_text_draft(list, &edit.session, offset);
            if let Some(draft) = &edit.session.text {
                pin.window
                    .set_ime_position(draft.origin.offset(offset.x, offset.y));
            }
            match edit.session.tool {
                _ if edit.session.text.is_some() => Cursor::IBeam,
                Tool::Text => Cursor::IBeam,
                Tool::Select => Cursor::Arrow,
                _ => Cursor::Cross,
            }
        } else if pin.hovered_button.is_some() {
            Cursor::Hand
        } else {
            Cursor::Arrow
        };
        pin.window.set_cursor(cursor);
        list.pop_clip();
        if pin.pending.is_some() && edit.is_none() {
            list.stroke_rect(bounds, radius, 2.0 * scale, theme::ACCENT);
        } else {
            list.stroke_rect(bounds, radius, 1.0, BORDER);
        }
        for (button, rect) in self.buttons(index) {
            let hovered = pin.hovered_button == Some(button);
            let (icon, background) = match button {
                PinButton::Close => (Icon::Close, CLOSE_HOVERED),
                PinButton::Stitch => (Icon::Check, STITCH_HOVERED),
            };
            list.fill_ellipse(
                rect,
                if hovered {
                    background
                } else {
                    BUTTON_BACKGROUND
                },
            );
            list.icon(
                rect.centered(12.0 * scale, 12.0 * scale),
                icon,
                theme::WHITE,
            );
        }
    }

    /// The buttons a pin shows, in pixels of its window.
    fn buttons(&self, index: usize) -> Vec<(PinButton, Rect)> {
        let pin = &self.pins[index];
        let scale = pin.window.scale();
        let window = pin.rect.rounded();
        let too_small = (window.w.min(window.h) as f32) < MIN_SIDE_FOR_BUTTONS * scale;
        if too_small || self.edit(pin.group).is_some() {
            return Vec::new();
        }
        let mut buttons = Vec::new();
        let group = self
            .group(pin.group)
            .map(|pin| (pin.id, pin.rect.rounded()));
        if pin_layout::close_button_holder(group) == Some(pin.id) {
            buttons.push((PinButton::Close, pin_layout::close_button(window.w, scale)));
        }
        if let Some(pending) = pin.pending
            && let Some(target) = self.index_of(pending.target)
        {
            let target = self.pins[target].rect.rounded();
            let rect = pin_layout::stitch_button(window, target, pending.side, scale);
            buttons.push((PinButton::Stitch, rect));
        }
        buttons
    }

    fn button_at(&self, index: usize, at: Point) -> Option<PinButton> {
        let buttons = self.buttons(index);
        buttons
            .into_iter()
            .find(|(_, rect)| rect.contains(at))
            .map(|(button, _)| button)
    }
}

/// Mouse
impl Pins {
    fn pressed(&mut self, index: usize, at: Point) {
        let pin = &mut self.pins[index];
        let (id, group) = (pin.id, pin.group);
        let mut window = pin.rect.rounded();
        if let Some(edit) = self.edits.iter_mut().find(|edit| edit.group == group) {
            let at = to_edit(edit, window, at);
            edit.session.color_open = false;
            edit.session.commit_text();
            match edit.session.press(at) {
                Press::Drag => pin.drawing = true,
                Press::BeginText => edit.session.text = Some(TextDraft::new(at)),
            }
            self.redraw_group(group);
            return;
        }
        let button = self.button_at(index, at);
        let pin = &mut self.pins[index];
        pin.pressed_button = button;
        if button.is_some() {
            return;
        }
        // The window may have been moved by something else.
        if let Some(actual) = pin.window.rect() {
            pin.rect = pin.rect.offset(actual.x - window.x, actual.y - window.y);
            window = pin.rect.rounded();
        }
        let (x, y) = platform::cursor_position();
        pin.drag = Some((x - window.x, y - window.y));
        self.forget_stitches_to(id);
    }

    fn mouse_moved(&mut self, index: usize, at: Point, modifiers: Modifiers) {
        let pin = &self.pins[index];
        let group = pin.group;
        let window = pin.rect.rounded();
        let (drawing, drag) = (pin.drawing, pin.drag);
        if let Some(edit) = self.edit_mut(group) {
            if drawing {
                let at = to_edit(edit, window, at);
                edit.session.drag(at);
                self.redraw_group(group);
            }
        } else if let Some(offset) = drag {
            self.drag_to(index, offset, modifiers.alt);
        } else {
            let hovered = self.button_at(index, at);
            if hovered != self.pins[index].hovered_button {
                self.pins[index].hovered_button = hovered;
                self.redraw(index);
            }
        }
    }

    /// Follows the cursor, sticking to other pins on the way unless `free`.
    fn drag_to(&mut self, index: usize, offset: (i32, i32), free: bool) {
        let (x, y) = platform::cursor_position();
        let pin = &self.pins[index];
        let (id, group) = (pin.id, pin.group);
        let current = pin.rect.rounded();
        let mut target = IRect::new(x - offset.0, y - offset.1, current.w, current.h);
        let was_pending = pin.pending.is_some();
        let mut pending = None;
        // Only single pins stick: a group could touch others in many places at once.
        if !free && self.group(group).count() == 1 {
            let others: Vec<Tile> = self
                .pins
                .iter()
                .filter(|other| other.id != id && self.edit(other.group).is_none())
                .map(|other| Tile {
                    id: other.id,
                    group: other.group,
                    rect: other.rect.rounded(),
                })
                .collect();
            if let Some(snap) = pin_layout::find_snap(target, &others, was_pending) {
                target = snap.rect;
                pending = Some(PendingStitch {
                    target: snap.target,
                    side: snap.side,
                });
            }
        }
        let changed = was_pending || pending.is_some();
        self.pins[index].pending = pending;
        let (dx, dy) = (target.x - current.x, target.y - current.y);
        if (dx, dy) != (0, 0) {
            for pin in self.pins.iter_mut().filter(|pin| pin.group == group) {
                pin.rect = pin.rect.offset(dx, dy);
            }
            self.place_windows(group);
        }
        if changed {
            self.redraw(index);
        }
    }

    fn place_windows(&self, group: u64) {
        render::move_windows(
            self.group(group)
                .map(|pin| (&pin.window, pin.rect.rounded())),
        );
    }

    fn released(&mut self, index: usize, at: Point) {
        let pin = &mut self.pins[index];
        let group = pin.group;
        if let Some(button) = pin.pressed_button.take() {
            if self.button_at(index, at) == Some(button) {
                match button {
                    PinButton::Close => self.close_group(group),
                    PinButton::Stitch => self.stitch(index),
                }
            }
        } else if std::mem::take(&mut pin.drawing) {
            if let Some(edit) = self.edit_mut(group) {
                edit.session.release();
                self.redraw_group(group);
            }
        } else if pin.drag.take().is_some() {
            self.redraw(index);
        }
    }

    fn right_released(&mut self, index: usize, settings: &ScreenshotConfig) -> Option<Export> {
        let pin = &self.pins[index];
        let group = pin.group;
        let state = MenuState {
            editing: self.edit(group).is_some(),
            pending: pin.pending.is_some(),
            grouped: self.group(group).count() > 1,
            zoomed: (pin.zoom - 1.0).abs() > 1e-6,
        };
        if let Some(edit) = self.edit_mut(group)
            && edit.session.text.take().is_some()
        {
            self.redraw_group(group);
            return None;
        }
        let (x, y) = platform::cursor_position();
        let command = self.pins[index]
            .window
            .popup_menu(&menu_items(state), x, y)?;
        self.run(index, command, settings)
    }

    fn toolbar_input(&mut self, index: usize, input: Input) {
        let edit = &mut self.edits[index];
        let group = edit.group;
        let scale = edit.toolbar.as_ref().map_or(1.0, Window::scale);
        let (bar, swatches) = edit.toolbar_layout(scale);
        let item = |at| toolbar::item_at(at, bar, &edit.items);
        let swatch = |at| toolbar::swatch_at(at, swatches).filter(|_| edit.session.color_open);
        match input {
            Input::MouseMove { at, .. } => {
                let hovered = (item(at), swatch(at));
                if hovered != (edit.hovered_item, edit.hovered_swatch) {
                    (edit.hovered_item, edit.hovered_swatch) = hovered;
                    edit.draw_toolbar(&mut self.list);
                }
            }
            // Fast clicks arrive as double clicks.
            Input::MouseDown {
                at,
                button: Button::Left,
                ..
            }
            | Input::DoubleClick {
                at,
                button: Button::Left,
            } => {
                if let Some(color) = swatch(at) {
                    edit.session.stroke_argb = color;
                    edit.session.color_open = false;
                    self.redraw_group(group);
                } else if let Some(item) = item(at) {
                    if edit.session.click_toolbar(item) {
                        self.redraw_group(group);
                    } else {
                        self.finish_edit(group, item == Item::Complete);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Keyboard and commands
impl Pins {
    fn key_pressed(
        &mut self,
        index: usize,
        key: u32,
        modifiers: Modifiers,
        settings: &ScreenshotConfig,
    ) -> Option<Export> {
        let group = self.pins[index].group;
        let command = match key {
            key::C if modifiers.ctrl => Some(MenuCommand::Copy),
            key::S if modifiers.ctrl => Some(MenuCommand::Save),
            key::E if modifiers.ctrl => Some(MenuCommand::Annotate),
            key::D if modifiers.ctrl => Some(MenuCommand::Detach),
            _ => None,
        };
        if let Some(command) = command {
            return self.run(index, command, settings);
        }
        let Some(edit) = self.edit_mut(group) else {
            match key {
                key::ESCAPE => self.close_group(group),
                key::ENTER => self.stitch(index),
                _ => {}
            }
            return None;
        };
        let session = &mut edit.session;
        let typing = session.text.is_some();
        let changed = match key {
            key::ESCAPE if typing => session.text.take().is_some(),
            key::ENTER if typing => {
                session.commit_text();
                true
            }
            key::ESCAPE | key::ENTER => {
                self.finish_edit(group, key == key::ENTER);
                return None;
            }
            key::BACKSPACE if typing => session.text.as_mut().is_some_and(TextDraft::backspace),
            key::BACKSPACE | key::DELETE if !typing => session.delete_selected(),
            key::Z if modifiers.ctrl && !modifiers.shift => {
                session.text.take().is_some() || session.undo()
            }
            key::Z | key::Y if modifiers.ctrl && !typing => session.redo(),
            _ => false,
        };
        if changed {
            self.redraw_group(group);
        }
        None
    }

    /// Changes the text being typed on a group, if there is any.
    fn edit_text(&mut self, group: u64, edit_draft: impl FnOnce(&mut TextDraft)) {
        if let Some(draft) = self
            .edit_mut(group)
            .and_then(|edit| edit.session.text.as_mut())
        {
            edit_draft(draft);
            self.redraw_group(group);
        }
    }

    fn run(
        &mut self,
        index: usize,
        command: MenuCommand,
        settings: &ScreenshotConfig,
    ) -> Option<Export> {
        let group = self.pins[index].group;
        match command {
            MenuCommand::Copy => return self.export(group, Destination::Clipboard),
            MenuCommand::Save => return self.export(group, Destination::File),
            MenuCommand::Annotate => self.start_edit(group, settings),
            MenuCommand::FinishEdit => self.finish_edit(group, true),
            MenuCommand::CancelEdit => self.finish_edit(group, false),
            MenuCommand::Stitch => self.stitch(index),
            MenuCommand::Detach => self.detach(index),
            MenuCommand::ActualSize => {
                if let Some(bounds) = self.bounds(group) {
                    self.zoom_group(index, bounds.x, bounds.y, 1.0 / self.pins[index].zoom);
                }
            }
            MenuCommand::Close => self.close_group(group),
            MenuCommand::CloseAll => self.close_all(),
        }
        None
    }

    fn bounds(&self, group: u64) -> Option<IRect> {
        self.group(group)
            .map(|pin| pin.rect.rounded())
            .reduce(IRect::union)
    }

    /// Zooms a group around a point of the screen. The limits are those of the pin at `index`.
    fn zoom_group(&mut self, index: usize, x: i32, y: i32, factor: f64) {
        let pin = &self.pins[index];
        let group = pin.group;
        let zoom = pin_layout::clamp_zoom(pin.zoom * factor, pin.image.width, pin.image.height);
        let factor = zoom / pin.zoom;
        if factor == 1.0 {
            return;
        }
        for pin in self.pins.iter_mut().filter(|pin| pin.group == group) {
            pin.zoom *= factor;
            pin.rect = pin.rect.scale_about(x, y, factor);
            pin.pending = None;
        }
        self.place_windows(group);
        self.redraw_group(group);
    }

    /// Joins a pin to the one it sticks to.
    fn stitch(&mut self, index: usize) {
        let pin = &mut self.pins[index];
        let (id, group, rect) = (pin.id, pin.group, pin.rect);
        let Some(pending) = pin.pending.take() else {
            return;
        };
        pin.hovered_button = None;
        let target = self
            .pins
            .iter()
            .find(|pin| pin.id == pending.target && pin.id != id);
        if let Some(target) = target
            && self.edit(target.group).is_none()
            && pin_layout::are_adjacent(rect.rounded(), target.rect.rounded())
        {
            let joined = target.group;
            self.pins[index].rect = rect.attach(target.rect, pending.side);
            for pin in self.pins.iter_mut().filter(|pin| pin.group == group) {
                pin.group = joined;
            }
            self.place_windows(joined);
            self.redraw_group(joined);
        } else {
            self.redraw(index);
        }
    }

    /// Takes a pin out of its group.
    fn detach(&mut self, index: usize) {
        let group = self.pins[index].group;
        if self.edit(group).is_some() || self.group(group).count() == 1 {
            return;
        }
        let alone = self.new_id();
        self.pins[index].group = alone;
        self.redraw_group(group);
        self.redraw_group(alone);
    }

    fn close_group(&mut self, group: u64) {
        self.edits.retain(|edit| edit.group != group);
        let closed: Vec<u64> = self.group(group).map(|pin| pin.id).collect();
        self.pins.retain(|pin| pin.group != group);
        closed
            .into_iter()
            .for_each(|id| self.forget_stitches_to(id));
    }

    fn forget_stitches_to(&mut self, id: u64) {
        for index in 0..self.pins.len() {
            let pin = &mut self.pins[index];
            if pin
                .pending
                .take_if(|pending| pending.target == id)
                .is_some()
            {
                pin.hovered_button = None;
                self.redraw(index);
            }
        }
    }

    fn start_edit(&mut self, group: u64, settings: &ScreenshotConfig) {
        if self.edit(group).is_some() {
            return;
        }
        // Mosaics average what is on the screen, so the group is merged at screen size.
        let tiles: Vec<TileImage> = self
            .group(group)
            .map(|pin| TileImage {
                rect: pin.rect.rounded().into(),
                image: &pin.image,
                zoom: 1.0,
            })
            .collect();
        let (Some(bounds), Some(backdrop)) = (self.bounds(group), pin_layout::compose(&tiles))
        else {
            return;
        };
        let scale = self
            .group(group)
            .next()
            .map_or(1.0, |pin| pin.window.scale());
        for pin in self.pins.iter_mut().filter(|pin| pin.group == group) {
            pin.pending = None;
            pin.drag = None;
            pin.hovered_button = None;
        }
        let items = toolbar::visible(&Item::PIN, &settings.hidden_toolbar_items);
        let screen = platform::work_area(bounds).into();
        let toolbar_rect = PinToolbarLayout::new(items.len()).place(bounds, scale, screen);
        self.edits.push(Edit {
            group,
            session: Session::new(&settings.annotation),
            preview: Preview::default(),
            backdrop,
            origin: (bounds.x, bounds.y),
            items,
            hovered_item: None,
            hovered_swatch: None,
            toolbar: self.renderer.create_pin_toolbar(toolbar_rect),
        });
        self.redraw_group(group);
    }

    /// Ends the annotation of a group. With `keep`, the annotations become part of the images.
    fn finish_edit(&mut self, group: u64, keep: bool) {
        let Some(index) = self.edits.iter().position(|edit| edit.group == group) else {
            return;
        };
        let mut session = self.edits.remove(index).session;
        self.pins
            .iter_mut()
            .for_each(|pin| pin.drawing &= pin.group != group);
        session.commit_drafts();
        if keep && !session.elements.is_empty() {
            let tiles: Vec<TileImage> = self.group(group).map(Pin::tile).collect();
            let renderer = &self.renderer;
            let flattened = pin_layout::flatten(&session.elements, &tiles, |text, size, color| {
                renderer.rasterize_text(text, size, color)
            });
            if let Some(flattened) = flattened {
                let pins = self.pins.iter_mut().filter(|pin| pin.group == group);
                for (pin, image) in pins.zip(flattened.images) {
                    pin.texture.update(&image);
                    pin.zoom = flattened.zoom;
                    pin.rect.w = f64::from(image.width) * pin.zoom;
                    pin.rect.h = f64::from(image.height) * pin.zoom;
                    pin.image = image;
                }
            }
        }
        self.redraw_group(group);
    }

    fn export(&mut self, group: u64, destination: Destination) -> Option<Export> {
        self.finish_edit(group, true);
        let tiles: Vec<TileImage> = self.group(group).map(Pin::tile).collect();
        let image = pin_layout::compose(&tiles)?;
        Some(Export { image, destination })
    }
}

/// From pixels of a pin to those of the image being annotated.
fn to_edit(edit: &Edit, window: IRect, at: Point) -> Point {
    at.offset(
        (window.x - edit.origin.0) as f32,
        (window.y - edit.origin.1) as f32,
    )
}

/// Copies a part of `image`, or nothing if it does not contain all of `region`.
fn crop(image: &Image, region: IRect) -> Option<Image> {
    let bounds = IRect::new(0, 0, image.width as i32, image.height as i32);
    if region.is_empty() || !bounds.contains(region) {
        return None;
    }
    let columns = region.x as usize..region.right() as usize;
    let rows = image.pixels().chunks_exact(image.width as usize);
    let rows = rows.skip(region.y as usize).take(region.h as usize);
    Some(Image {
        bgra: rows
            .flat_map(|row| row[columns.clone()].as_flattened())
            .copied()
            .collect(),
        width: region.w as u32,
        height: region.h as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::document::Shape;

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Image {
        Image {
            bgra: color.repeat((width * height) as usize),
            width,
            height,
        }
    }

    struct Fixture {
        pins: Pins,
        settings: ScreenshotConfig,
    }

    impl Fixture {
        /// A red and a blue pin of 60 x 60 pixels, the second one at an offset from the first.
        fn new(dx: i32, dy: i32) -> Self {
            let mut pins = Pins::new(Renderer::new(0).unwrap());
            assert!(pins.add(solid(60, 60, RED), 100, 100));
            assert!(pins.add(solid(60, 60, BLUE), 100 + dx, 100 + dy));
            Self {
                pins,
                settings: ScreenshotConfig::default(),
            }
        }

        fn stitch(&mut self) {
            let target = self.pins.pins[0].id;
            let side = Side::Right;
            self.pins.pins[1].pending = Some(PendingStitch { target, side });
            self.key(1, key::ENTER, false);
            assert_eq!(self.pins.pins[0].group, self.pins.pins[1].group);
        }

        fn send(&mut self, index: usize, input: Input) -> Option<Export> {
            let event = Event {
                window: self.pins.pins[index].window.id(),
                kind: WindowKind::Pin,
                input,
            };
            self.pins.handle(event, &self.settings)
        }

        fn key(&mut self, index: usize, key: u32, ctrl: bool) -> Option<Export> {
            let modifiers = Modifiers {
                ctrl,
                ..Modifiers::default()
            };
            self.send(index, Input::KeyDown { key, modifiers })
        }

        fn drag(&mut self, from: Point, to: Point) {
            let (button, modifiers) = (Button::Left, Modifiers::default());
            self.send(
                0,
                Input::MouseDown {
                    at: from,
                    button,
                    modifiers,
                },
            );
            self.send(0, Input::MouseMove { at: to, modifiers });
            self.send(0, Input::MouseUp { at: to, button });
        }

        fn session(&mut self) -> &mut Session {
            &mut self.pins.edits[0].session
        }

        fn click_toolbar(&mut self, item: Item) {
            let edit = &self.pins.edits[0];
            let window = edit.toolbar.as_ref().unwrap();
            let (bar, _) = edit.toolbar_layout(window.scale());
            let index = edit.items.iter().position(|i| *i == item).unwrap();
            let at = toolbar::item_rect(bar, index, edit.items.len()).center();
            let event = Event {
                window: window.id(),
                kind: WindowKind::PinToolbar,
                input: Input::MouseDown {
                    at,
                    button: Button::Left,
                    modifiers: Modifiers::default(),
                },
            };
            self.pins.handle(event, &self.settings);
        }
    }

    #[test]
    fn menu_offers_what_makes_sense() {
        let commands = |state| -> Vec<MenuCommand> {
            menu_items(state)
                .into_iter()
                .flatten()
                .map(|(command, _)| command)
                .collect()
        };
        use MenuCommand::*;
        let plain = commands(MenuState::default());
        assert_eq!(plain, [Copy, Save, Annotate, Close, CloseAll]);
        let all = MenuState {
            editing: false,
            pending: true,
            grouped: true,
            zoomed: true,
        };
        let expected = [
            Copy, Save, Annotate, Stitch, Detach, ActualSize, Close, CloseAll,
        ];
        assert_eq!(commands(all), expected);
        let editing = commands(MenuState {
            editing: true,
            ..all
        });
        assert_eq!(
            editing,
            [Copy, Save, FinishEdit, CancelEdit, Close, CloseAll]
        );
    }

    #[test]
    fn groups_zoom_together_and_come_apart() {
        let mut f = Fixture::new(60, 0);
        f.stitch();
        let at = Point::new(30.0, 30.0);
        f.send(0, Input::Wheel { at, notches: 1.0 });
        let [a, b] = [0, 1].map(|i| f.pins.pins[i].rect.rounded());
        assert_eq!((a.w, a.right()), (66, b.x));
        assert_eq!(f.pins.pins[1].window.rect(), Some(b));
        f.pins.run(0, MenuCommand::ActualSize, &f.settings);
        assert_eq!(f.pins.pins[1].rect.rounded().w, 60);

        f.key(1, key::D, true);
        assert_ne!(f.pins.pins[0].group, f.pins.pins[1].group);
        f.key(1, key::ESCAPE, false);
        assert_eq!(f.pins.len(), 1);
        f.pins.close_all();
        assert!(f.pins.is_empty());
    }

    #[test]
    fn annotations_cross_the_seam_and_are_exported() {
        let mut f = Fixture::new(60, 0);
        f.stitch();
        f.key(0, key::E, true);
        assert!(
            f.pins
                .owns_hwnd(f.pins.edits[0].toolbar.as_ref().unwrap().hwnd())
        );
        f.click_toolbar(Item::Rect);
        f.session().stroke_argb = 0xFF00_FF00;
        f.drag(Point::new(10.0, 10.0), Point::new(100.0, 40.0));
        assert_eq!(f.session().elements.len(), 1);
        f.click_toolbar(Item::Text);
        let at = Point::new(15.0, 20.0);
        f.drag(at, at);
        f.send(0, Input::ImeCommit("字".into()));

        let export = f.key(0, key::C, true).unwrap();
        assert!(f.pins.edits.is_empty(), "copying finishes the annotation");
        assert_eq!(export.destination, Destination::Clipboard);
        assert_eq!((export.image.width, export.image.height), (120, 60));
        for pin in &f.pins.pins {
            let green = |p: &&[u8; 4]| p[1] > 180 && p[0] < 100 && p[2] < 100;
            assert!(pin.image.pixels().iter().filter(green).count() > 20);
        }
    }

    #[test]
    fn another_device_can_take_over_while_annotating() {
        let mut f = Fixture::new(60, 0);
        f.stitch();
        f.key(0, key::E, true);
        f.click_toolbar(Item::Rect);
        f.drag(Point::new(10.0, 10.0), Point::new(100.0, 40.0));
        let place = |f: &Fixture| {
            let toolbar = f.pins.edits[0].toolbar.as_ref().unwrap().rect();
            (f.pins.pins[1].window.rect(), toolbar)
        };
        let before = place(&f);
        f.pins.replace_device(Renderer::new(0).unwrap());
        assert_eq!(place(&f), before);
        f.drag(Point::new(20.0, 20.0), Point::new(90.0, 50.0));
        assert_eq!(f.session().elements.len(), 2);
        f.click_toolbar(Item::Complete);
        assert!(f.pins.edits.is_empty());
        assert!(f.pins.pins[0].image != solid(60, 60, RED));
    }

    #[test]
    fn toolbar_can_cancel_and_text_can_be_typed() {
        let mut f = Fixture::new(200, 0);
        f.key(0, key::E, true);
        f.click_toolbar(Item::Color);
        assert!(f.session().color_open);
        f.click_toolbar(Item::Text);
        let at = Point::new(15.0, 20.0);
        f.drag(at, at);
        for char in ['a', 'b'] {
            let modifiers = Modifiers::default();
            f.send(0, Input::Char { char, modifiers });
        }
        f.key(0, key::BACKSPACE, false);
        f.key(0, key::ENTER, false);
        assert!(matches!(&f.session().elements[0].shape, Shape::Text { text, .. } if text == "a"));
        f.click_toolbar(Item::Cancel);
        assert!(f.pins.edits.is_empty());
        assert!(
            f.pins.pins[0].image == solid(60, 60, RED),
            "nothing was drawn"
        );
    }

    #[test]
    fn gaps_between_pins_stay_transparent() {
        let mut f = Fixture::new(60, 20);
        f.stitch();
        let export = f.key(0, key::S, true).unwrap();
        assert_eq!(export.destination, Destination::File);
        assert_eq!((export.image.width, export.image.height), (120, 80));
        assert_eq!(export.image.pixels()[5 * 120 + 90], [0; 4]);
        assert_eq!(export.image.pixels()[30 * 120 + 90], BLUE);
    }

    #[test]
    fn small_pins_have_no_buttons() {
        let mut f = Fixture::new(200, 0);
        let scale = f.pins.pins[0].window.scale();
        assert_eq!(f.pins.buttons(0).is_empty(), 60.0 < 48.0 * scale);
        assert!(f.pins.add(solid(400, 300, RED), 100, 300));
        let (button, rect) = f.pins.buttons(2)[0];
        assert_eq!(button, PinButton::Close);
        let (at, button) = (rect.center(), Button::Left);
        let modifiers = Modifiers::default();
        f.send(
            2,
            Input::MouseDown {
                at,
                button,
                modifiers,
            },
        );
        f.send(2, Input::MouseUp { at, button });
        assert_eq!(f.pins.len(), 2);
    }
}
