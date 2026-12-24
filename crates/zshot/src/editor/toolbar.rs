//! Toolbar buttons and where the bar, the colour popup and the result panel go.
//!
//! Sizes are in logical pixels; functions that place things take already scaled sizes.

use crate::editor::document::Tool;
use crate::editor::theme;
use crate::geom::{IRect, Point, Rect, clamp};
use crate::render::Icon;

pub const BTN: f32 = 36.0;
pub const ICON: f32 = 20.0;
/// Smaller than the icons, otherwise the filled circle looks oversized next to them.
pub const SWATCH_ICON: f32 = 16.0;
pub const PAD: f32 = 4.0;
pub const ITEM_GAP: f32 = 2.0;
pub const H: f32 = 44.0;
pub const ANCHOR_GAP: f32 = 8.0;
pub const SWATCH: f32 = 22.0;
pub const SWATCH_GAP: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Select,
    Rect,
    Arrow,
    Pen,
    Mosaic,
    Text,
    Color,
    Undo,
    Redo,
    Clear,
    Ocr,
    Translate,
    LongCapture,
    Pin,
    Save,
    Complete,
    Cancel,
}

impl Item {
    /// Every button of the overlay toolbar, in display order.
    pub const OVERLAY: [Self; 17] = [
        Self::Select,
        Self::Rect,
        Self::Arrow,
        Self::Pen,
        Self::Mosaic,
        Self::Text,
        Self::Color,
        Self::Undo,
        Self::Redo,
        Self::Clear,
        Self::Ocr,
        Self::Translate,
        Self::LongCapture,
        Self::Pin,
        Self::Save,
        Self::Complete,
        Self::Cancel,
    ];

    /// The toolbar below a pin: drawing tools only.
    pub const PIN: [Self; 12] = [
        Self::Select,
        Self::Rect,
        Self::Arrow,
        Self::Pen,
        Self::Mosaic,
        Self::Text,
        Self::Color,
        Self::Undo,
        Self::Redo,
        Self::Clear,
        Self::Complete,
        Self::Cancel,
    ];

    /// The name in `settings.json`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Rect => "rect",
            Self::Arrow => "arrow",
            Self::Pen => "pen",
            Self::Mosaic => "mosaic",
            Self::Text => "text",
            Self::Color => "color",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Clear => "clear",
            Self::Ocr => "ocr",
            Self::Translate => "translate",
            Self::LongCapture => "longCapture",
            Self::Pin => "pin",
            Self::Save => "save",
            Self::Complete => "complete",
            Self::Cancel => "cancel",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "选择",
            Self::Rect => "矩形",
            Self::Arrow => "箭头",
            Self::Pen => "画笔",
            Self::Mosaic => "马赛克",
            Self::Text => "文字",
            Self::Color => "颜色",
            Self::Undo => "撤销",
            Self::Redo => "重做",
            Self::Clear => "清空",
            Self::Ocr => "取字",
            Self::Translate => "翻译",
            Self::LongCapture => "长截图",
            Self::Pin => "钉住",
            Self::Save => "保存",
            Self::Complete => "完成",
            Self::Cancel => "取消",
        }
    }

    /// `None` for the colour button, which shows the current colour instead.
    pub fn icon(self) -> Option<Icon> {
        Some(match self {
            Self::Select => Icon::Select,
            Self::Rect => Icon::Rect,
            Self::Arrow => Icon::Arrow,
            Self::Pen => Icon::Pen,
            Self::Mosaic => Icon::Mosaic,
            Self::Text => Icon::Text,
            Self::Color => return None,
            Self::Undo => Icon::Undo,
            Self::Redo => Icon::Redo,
            Self::Clear => Icon::Clear,
            Self::Ocr => Icon::Ocr,
            Self::Translate => Icon::Translate,
            Self::LongCapture => Icon::LongCapture,
            Self::Pin => Icon::Pin,
            Self::Save => Icon::Save,
            Self::Complete => Icon::Complete,
            Self::Cancel => Icon::Cancel,
        })
    }

    /// The drawing tool this button selects, if it is a tool button.
    pub fn tool(self) -> Option<Tool> {
        Some(match self {
            Self::Select => Tool::Select,
            Self::Rect => Tool::Rect,
            Self::Arrow => Tool::Arrow,
            Self::Pen => Tool::Pen,
            Self::Mosaic => Tool::Mosaic,
            Self::Text => Tool::Text,
            _ => return None,
        })
    }

    /// Without these two there would be no way out of the overlay by mouse.
    pub fn always_visible(self) -> bool {
        matches!(self, Self::Complete | Self::Cancel)
    }

    pub fn is_visible(self, hidden: &[String]) -> bool {
        self.always_visible() || !hidden.iter().any(|id| id == self.id())
    }
}

/// The buttons of `items` that the user did not hide.
pub fn visible(items: &[Item], hidden: &[String]) -> Vec<Item> {
    items
        .iter()
        .copied()
        .filter(|item| item.is_visible(hidden))
        .collect()
}

/// Length of `n` cells with `gap` between them, plus the padding on both ends.
fn row_length(n: usize, cell: f32, gap: f32) -> f32 {
    PAD * 2.0 + n as f32 * cell + n.saturating_sub(1) as f32 * gap
}

pub fn bar_width(n: usize) -> f32 {
    row_length(n, BTN, ITEM_GAP)
}

/// Size of the row of colour swatches.
pub fn swatches_size() -> (f32, f32) {
    (
        row_length(theme::SWATCHES.len(), SWATCH, SWATCH_GAP),
        SWATCH + PAD * 2.0,
    )
}

/// Button `index` of a bar with `count` buttons drawn at `bar`, at any scale.
pub fn item_rect(bar: Rect, index: usize, count: usize) -> Rect {
    let scale = bar.w / bar_width(count);
    Rect::new(
        bar.x + (PAD + index as f32 * (BTN + ITEM_GAP)) * scale,
        bar.y + PAD * scale,
        BTN * scale,
        BTN * scale,
    )
}

/// The index of the cell at `offset` from the start of a row, or `None` in a gap or outside.
fn cell_at(offset: f32, cell: f32, gap: f32, count: usize) -> Option<usize> {
    if offset < 0.0 {
        return None;
    }
    let index = (offset / (cell + gap)) as usize;
    let within = offset - index as f32 * (cell + gap);
    (index < count && within <= cell).then_some(index)
}

/// The button under `p`, if any. The padding and the gaps belong to no button.
pub fn item_at(p: Point, bar: Rect, items: &[Item]) -> Option<Item> {
    if !bar.contains(p) {
        return None;
    }
    let scale = bar.w / bar_width(items.len());
    cell_at((p.x - bar.x) / scale - PAD, BTN, ITEM_GAP, items.len()).map(|i| items[i])
}

/// The colour under `p` when the swatch row is drawn at `row`.
pub fn swatch_at(p: Point, row: Rect) -> Option<u32> {
    if !row.contains(p) {
        return None;
    }
    let scale = row.w / swatches_size().0;
    let y = (p.y - row.y) / scale - PAD;
    if !(0.0..=SWATCH).contains(&y) {
        return None;
    }
    cell_at(
        (p.x - row.x) / scale - PAD,
        SWATCH,
        SWATCH_GAP,
        theme::SWATCHES.len(),
    )
    .map(|i| theme::SWATCHES[i])
}

/// Below the selection, or above it when there is no room, always inside `monitor`.
pub fn place_toolbar(selection: Rect, w: f32, h: f32, monitor: Rect, gap: f32) -> Point {
    let below = selection.bottom() + gap;
    let y = if below + h <= monitor.bottom() {
        below
    } else {
        selection.y - gap - h
    };
    Point::new(
        clamp(
            selection.center().x - w / 2.0,
            monitor.x,
            monitor.right() - w,
        ),
        clamp(y, monitor.y, monitor.bottom() - h),
    )
}

/// Above the bar and centred on its button; below the bar when there is no room above.
pub fn place_popup(button: Rect, bar: Rect, w: f32, h: f32, monitor: Rect, gap: f32) -> Point {
    let above = bar.y - gap - h;
    Point::new(
        clamp(button.center().x - w / 2.0, monitor.x, monitor.right() - w),
        if above >= monitor.y {
            above
        } else {
            bar.bottom() + gap
        },
    )
}

/// The vertical anchor of the result panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelY {
    BelowBar,
    AboveBar,
    Top(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelPlacement {
    pub x: f32,
    pub y: PanelY,
    pub body_max_h: f32,
}

/// Scaled measurements of the result panel.
#[derive(Clone, Copy, Debug)]
pub struct PanelSize {
    pub w: f32,
    /// Height of everything but the text.
    pub chrome: f32,
    pub body_min: f32,
    pub body_max: f32,
    /// Distance to the toolbar or the selection.
    pub gap: f32,
    /// Distance to the edges of the monitor.
    pub margin: f32,
}

/// Places the result panel off the selection if at all possible: on the toolbar's side of it,
/// to its right, to its left, and only then on the roomier side of the toolbar.
pub fn place_panel(bar: Rect, selection: Rect, monitor: Rect, size: PanelSize) -> PanelPlacement {
    let area = monitor.inset(size.margin);
    let need = size.chrome + size.body_min;
    let place = |x: f32, y: PanelY, room: f32| PanelPlacement {
        x,
        y,
        body_max_h: clamp(room - size.chrome, size.body_min, size.body_max),
    };

    let x = clamp(bar.x, area.x, area.right() - size.w);
    let room_below = area.bottom() - (bar.bottom() + size.gap);
    let room_above = bar.y - size.gap - area.y;
    let below = place(x, PanelY::BelowBar, room_below);
    let above = place(x, PanelY::AboveBar, room_above);
    if bar.center().y >= selection.center().y {
        if room_below >= need {
            return below;
        }
    } else if room_above >= need {
        return above;
    }

    let top = selection.y.max(area.y);
    let room_beside = selection.bottom().min(area.bottom()) - top;
    if room_beside >= need {
        let right = selection.right() + size.gap;
        if right + size.w <= area.right() {
            return place(right, PanelY::Top(top), room_beside);
        }
        let left = selection.x - size.gap - size.w;
        if left >= area.x {
            return place(left, PanelY::Top(top), room_beside);
        }
    }
    if room_below >= room_above {
        below
    } else {
        above
    }
}

/// Transparent border of the toolbar window for the shadows.
const SHADOW_MARGIN: f32 = 10.0;

/// Logical layout of the window below a pin: the swatch row, a gap, then the bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinToolbarLayout {
    pub w: f32,
    pub h: f32,
    pub bar: Rect,
}

impl PinToolbarLayout {
    pub fn new(items: usize) -> Self {
        let (swatches_w, swatches_h) = swatches_size();
        let bar_w = bar_width(items);
        let w = bar_w.max(swatches_w) + 2.0 * SHADOW_MARGIN;
        let y = SHADOW_MARGIN + swatches_h + ANCHOR_GAP;
        let bar = Rect::new((w - bar_w) / 2.0, y, bar_w, H);
        Self {
            w,
            h: bar.bottom() + SHADOW_MARGIN,
            bar,
        }
    }

    /// The swatch row, centred on the colour button as far as the window allows.
    pub fn swatches(&self, color_index: usize, items: usize) -> Rect {
        let (w, h) = swatches_size();
        let button = item_rect(self.bar, color_index, items);
        Rect::new(
            clamp(
                button.center().x - w / 2.0,
                SHADOW_MARGIN,
                self.w - w - SHADOW_MARGIN,
            ),
            SHADOW_MARGIN,
            w,
            h,
        )
    }

    /// Where the window goes relative to the pins it belongs to, in physical pixels.
    pub fn place(&self, pins: IRect, scale: f32, monitor: Rect) -> IRect {
        let (w, h) = (self.w * scale, self.h * scale);
        let margin = SHADOW_MARGIN * scale;
        let (inner_w, inner_h) = (w - 2.0 * margin, h - 2.0 * margin);
        let gap = ANCHOR_GAP * scale;
        let at = place_toolbar(pins.into(), inner_w, inner_h, monitor, gap);
        IRect::new(
            (at.x - margin).round() as i32,
            (at.y - margin).round() as i32,
            w.round() as i32,
            h.round() as i32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);

    fn hidden(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn only_complete_and_cancel_cannot_be_hidden() {
        let all: Vec<String> = Item::OVERLAY.iter().map(|item| item.id().into()).collect();
        assert_eq!(
            visible(&Item::OVERLAY, &all),
            [Item::Complete, Item::Cancel]
        );
        assert_eq!(visible(&Item::OVERLAY, &[]), Item::OVERLAY);
        assert_eq!(
            visible(&Item::PIN, &hidden(&["save", "unknown"])),
            Item::PIN
        );
        assert!(!Item::Redo.is_visible(&hidden(&["text", "redo"])));
    }

    #[test]
    fn toolbar_prefers_the_space_below_the_selection() {
        let place = |selection, monitor| place_toolbar(selection, 400.0, 40.0, monitor, 8.0);
        let below = place(Rect::new(300.0, 80.0, 200.0, 120.0), MONITOR);
        assert_eq!(below, Point::new(200.0, 208.0));
        let above = place(Rect::new(300.0, 1000.0, 200.0, 60.0), MONITOR);
        assert_eq!(above, Point::new(200.0, 952.0));
        let small = Rect::new(0.0, 0.0, 500.0, 80.0);
        let clamped = place(Rect::new(10.0, 10.0, 40.0, 20.0), small);
        assert_eq!(clamped, Point::new(0.0, 38.0));
    }

    fn panel(bar: Rect, selection: Rect, monitor: Rect) -> PanelPlacement {
        let size = PanelSize {
            w: 320.0,
            chrome: 80.0,
            body_min: 48.0,
            body_max: 260.0,
            gap: 8.0,
            margin: 4.0,
        };
        place_panel(bar, selection, monitor, size)
    }

    #[test]
    fn panel_stays_on_the_toolbar_side() {
        let p = panel(
            Rect::new(100.0, 208.0, 538.0, 44.0),
            Rect::new(100.0, 80.0, 200.0, 120.0),
            MONITOR,
        );
        assert_eq!((p.x, p.y, p.body_max_h), (100.0, PanelY::BelowBar, 260.0));
        // Above the bar there is less room than below, but below would cover the selection.
        let p = panel(
            Rect::new(100.0, 148.0, 538.0, 44.0),
            Rect::new(100.0, 200.0, 800.0, 800.0),
            MONITOR,
        );
        assert_eq!((p.y, p.body_max_h), (PanelY::AboveBar, 56.0));
    }

    #[test]
    fn panel_goes_beside_tall_selections() {
        let bar = Rect::new(100.0, 8.0, 538.0, 44.0);
        let right = panel(bar, Rect::new(100.0, 60.0, 800.0, 980.0), MONITOR);
        assert_eq!(
            (right.x, right.y, right.body_max_h),
            (908.0, PanelY::Top(60.0), 260.0)
        );
        let left = panel(bar, Rect::new(1500.0, 60.0, 380.0, 980.0), MONITOR);
        assert_eq!((left.x, left.y), (1172.0, PanelY::Top(60.0)));
    }

    #[test]
    fn panel_covers_the_selection_only_when_it_fills_the_monitor() {
        let p = panel(Rect::new(100.0, 1032.0, 538.0, 44.0), MONITOR, MONITOR);
        assert_eq!((p.y, p.body_max_h), (PanelY::AboveBar, 260.0));
    }

    #[test]
    fn panel_shrinks_and_shifts_to_fit() {
        let p = panel(
            Rect::new(100.0, 182.0, 462.0, 44.0),
            Rect::new(100.0, 20.0, 800.0, 150.0),
            Rect::new(0.0, 0.0, 1920.0, 400.0),
        );
        assert_eq!((p.y, p.body_max_h), (PanelY::BelowBar, 82.0));
        let p = panel(
            Rect::new(1218.0, 208.0, 82.0, 44.0),
            Rect::new(900.0, 80.0, 200.0, 120.0),
            Rect::new(800.0, 0.0, 500.0, 1080.0),
        );
        assert_eq!((p.x, p.y), (976.0, PanelY::BelowBar));
    }

    #[test]
    fn popup_hangs_above_its_button() {
        let n = 15;
        let (w, h) = swatches_size();
        let place = |x: f32, y: f32| {
            let bar = Rect::new(x, y, bar_width(n), H);
            let button = item_rect(bar, 6, n);
            (button, place_popup(button, bar, w, h, MONITOR, ANCHOR_GAP))
        };
        let (button, p) = place(500.0, 600.0);
        assert_eq!(
            p,
            Point::new(button.center().x - w / 2.0, 600.0 - ANCHOR_GAP - h)
        );
        assert_eq!(place(500.0, 0.0).1.y, H + ANCHOR_GAP);
        assert_eq!(place(1800.0, 600.0).1.x, 1920.0 - w);
        assert_eq!(place(-300.0, 600.0).1.x, 0.0);
    }

    #[test]
    fn padding_and_gaps_hit_nothing() {
        let items = [Item::Select, Item::Complete, Item::Cancel];
        for scale in [1.0, 1.5] {
            let bar = Rect::new(100.0, 200.0, bar_width(3) * scale, H * scale);
            let at = |x: f32| item_at(Point::new(100.0 + x * scale, 220.0), bar, &items);
            assert_eq!(at(2.0), None);
            assert_eq!(at(20.0), Some(Item::Select));
            assert_eq!(at(41.0), None);
            assert_eq!(at(60.0), Some(Item::Complete));
            assert_eq!(at(100.0), Some(Item::Cancel));
            assert_eq!(at(-50.0), None);
        }
        let (w, h) = swatches_size();
        let row = Rect::new(50.0, 60.0, w, h);
        let at = |x| swatch_at(Point::new(x, 70.0), row);
        assert_eq!(at(52.0), None);
        assert_eq!(at(60.0), Some(theme::SWATCHES[0]));
        assert_eq!(at(79.0), None);
        assert_eq!(at(90.0), Some(theme::SWATCHES[1]));
    }

    #[test]
    fn pin_toolbar_window_fits_bar_and_swatches() {
        let wide = PinToolbarLayout::new(12);
        assert_eq!((wide.w, wide.bar.x, wide.bar.w), (482.0, 10.0, 462.0));
        assert_eq!(wide.h, swatches_size().1 + ANCHOR_GAP + H + 20.0);
        assert!(wide.swatches(6, 12).right() <= wide.w);
        let narrow = PinToolbarLayout::new(2);
        assert_eq!(narrow.w, swatches_size().0 + 20.0);
        assert!(narrow.bar.x > 0.0);
        let placed = wide.place(IRect::new(200, 100, 300, 200), 1.0, MONITOR);
        assert_eq!((placed.y, placed.w), (298, 482));
    }
}
