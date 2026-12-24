//! Drawing shared by the overlay and the pins: annotations while they are edited, the toolbar
//! and the colour swatches.

use crate::editor::document::{Element, Session, Shape, TEXT_FONT_SIZE, mosaic_cells};
use crate::editor::raster::{self, Canvas, CoverageRun, MosaicTile};
use crate::editor::theme;
use crate::editor::toolbar::{self, Item};
use crate::geom::{IRect, Point, Rect};
use crate::image::Image;
use crate::render::{DrawList, text};

/// What the user finished: an image and where it should go.
#[derive(Clone, Debug, PartialEq)]
pub struct Export {
    pub image: Image,
    pub destination: Destination,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Clipboard,
    File,
    /// A file, after asking for its name.
    ChosenFile,
    ClipboardAndFile,
}

enum Layer {
    Mask(Vec<CoverageRun>),
    Mosaic(Vec<MosaicTile>),
    Text,
}

/// The annotations of a session, prepared for drawing. Only what changed is prepared again.
#[derive(Default)]
pub struct Preview(Vec<(Element, Layer)>);

impl Preview {
    /// `read` returns a part of the edited image, which is `width` x `height` pixels.
    pub fn update(
        &mut self,
        session: &Session,
        width: i32,
        height: i32,
        read: impl Fn(IRect) -> Option<Image>,
    ) {
        let mut old = std::mem::take(&mut self.0);
        self.0 = session
            .visible()
            .map(
                |element| match old.iter().position(|(known, _)| known == element) {
                    Some(index) => old.swap_remove(index),
                    None => (element.clone(), prepare(element, width, height, &read)),
                },
            )
            .collect();
    }

    /// `offset` is where the edited image starts in the window.
    pub fn draw(&self, list: &mut DrawList, offset: Point) {
        for (element, layer) in &self.0 {
            match layer {
                Layer::Mask(runs) => list.coverage(offset, runs, element.stroke),
                Layer::Mosaic(tiles) => {
                    for tile in tiles {
                        list.fill_rect(tile.rect.offset(offset.x, offset.y), 0.0, tile.argb);
                    }
                }
                Layer::Text => {
                    if let Shape::Text { text, font_size } = &element.shape {
                        let at = element.bounds.offset(offset.x, offset.y);
                        let rect = Rect::new(at.x, at.y, 0.0, 0.0);
                        list.text(rect, text, *font_size, element.stroke, 0);
                    }
                }
            }
        }
    }
}

fn prepare(
    element: &Element,
    width: i32,
    height: i32,
    read: impl Fn(IRect) -> Option<Image>,
) -> Layer {
    match &element.shape {
        Shape::Text { .. } => Layer::Text,
        Shape::Mosaic { points, block } => {
            let cells = mosaic_cells(points, *block);
            let bounds = cells
                .iter()
                .map(|(x, y)| IRect::new(x * block, y * block, *block, *block))
                .reduce(IRect::union)
                .unwrap_or_default();
            let visible = IRect::from_edges(
                bounds.x.max(0),
                bounds.y.max(0),
                bounds.right().min(width),
                bounds.bottom().min(height),
            );
            let tiles = read(visible).map(|mut image| {
                let canvas = Canvas::new(&mut image.bgra, image.width);
                canvas.mosaic_tiles(points, *block, (visible.x, visible.y))
            });
            Layer::Mosaic(tiles.unwrap_or_default())
        }
        _ => Layer::Mask(
            raster::element_mask(element)
                .map(|mask| mask.runs())
                .unwrap_or_default(),
        ),
    }
}

/// The text being typed, with a caret and an underline while the input method is composing.
pub fn draw_text_draft(list: &mut DrawList, session: &Session, offset: Point) {
    let Some(draft) = &session.text else {
        return;
    };
    let at = draft.origin.offset(offset.x, offset.y);
    let content = draft.content();
    let rect = Rect::new(at.x, at.y, 0.0, 0.0);
    list.text(
        rect,
        &format!("{content}|"),
        TEXT_FONT_SIZE,
        session.stroke_argb,
        0,
    );
    if draft.is_composing() {
        let width = (content.chars().count() as f32 * 14.0).max(16.0);
        let y = at.y + TEXT_FONT_SIZE + 3.0;
        list.line(
            Point::new(at.x, y),
            Point::new(at.x + width, y),
            1.5,
            theme::ACCENT,
        );
    }
}

/// How far the shadow of a surface reaches, in logical pixels.
#[derive(Clone, Copy)]
pub struct Shadow {
    pub blur: f32,
    pub offset: f32,
}

/// The rounded background of everything that floats.
pub fn draw_surface(list: &mut DrawList, rect: Rect, shadow: Shadow, scale: f32) {
    let radius = theme::TOOLBAR_RADIUS * scale;
    let Shadow { blur, offset } = shadow;
    list.shadow(
        rect,
        radius,
        blur * scale,
        offset * scale,
        theme::CHROME_SHADOW,
    );
    list.fill_rect(rect, radius, theme::SURFACE);
    list.stroke_rect(rect, radius, 1.0, theme::BORDER);
}

/// The buttons of a toolbar whose background is already there.
pub fn draw_toolbar_items(
    list: &mut DrawList,
    bar: Rect,
    items: &[Item],
    session: &Session,
    hovered: Option<Item>,
    scale: f32,
) {
    for (index, item) in items.iter().copied().enumerate() {
        let button = toolbar::item_rect(bar, index, items.len());
        let active = match item {
            Item::Color => session.color_open,
            _ => item.tool() == Some(session.tool),
        };
        let disabled = match item {
            Item::Undo => !session.can_undo(),
            Item::Redo => !session.can_redo(),
            _ => false,
        };
        let radius = theme::TOOLBAR_BTN_RADIUS * scale;
        if active {
            list.fill_rect(button, radius, theme::ACTIVE_BG);
        } else if hovered == Some(item) && !disabled {
            list.fill_rect(button, radius, theme::ELEVATED_SURFACE);
        }
        let color = match item {
            _ if disabled => theme::DISABLED_FG,
            _ if active => theme::ACCENT,
            Item::Complete => theme::SUCCESS,
            Item::Cancel => theme::DANGER,
            _ => theme::PRIMARY_FG,
        };
        match item.icon() {
            Some(icon) => {
                let size = toolbar::ICON * scale;
                list.icon(button.centered(size, size), icon, color);
            }
            None => {
                let size = toolbar::SWATCH_ICON * scale;
                let circle = button.centered(size, size);
                list.fill_ellipse(circle, session.stroke_argb | 0xFF00_0000);
                list.stroke_ellipse(circle, 1.2 * scale, theme::BORDER);
            }
        }
    }
}

/// The row of colours to choose from, without a background.
pub fn draw_swatches(
    list: &mut DrawList,
    row: Rect,
    selected: u32,
    hovered: Option<u32>,
    scale: f32,
) {
    let size = toolbar::SWATCH * scale;
    let step = size + toolbar::SWATCH_GAP * scale;
    let pad = toolbar::PAD * scale;
    for (i, color) in theme::SWATCHES.into_iter().enumerate() {
        let circle = Rect::new(row.x + pad + i as f32 * step, row.y + pad, size, size);
        list.fill_ellipse(circle, color);
        if color == selected || hovered == Some(color) {
            list.stroke_ellipse(circle, 2.2 * scale, theme::ACCENT);
        } else {
            list.stroke_ellipse(circle, 1.0, theme::BORDER);
        }
    }
}

/// A filled rectangle with a centred label.
pub fn draw_chip(
    list: &mut DrawList,
    rect: Rect,
    label: &str,
    background: u32,
    color: u32,
    scale: f32,
) {
    list.fill_rect(rect, 6.0 * scale, background);
    list.text(
        rect,
        label,
        12.0 * scale,
        color,
        text::CENTER | text::MIDDLE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::document::Tool;
    use std::cell::Cell;

    #[test]
    fn preview_only_prepares_what_changed() {
        let mut session = Session::default();
        session.tool = Tool::Mosaic;
        let reads = Cell::new(0);
        let read = |region: IRect| {
            reads.set(reads.get() + 1);
            assert!(
                region.x >= 0 && region.y >= 0 && region.right() <= 200 && region.bottom() <= 100
            );
            Some(Image {
                bgra: vec![9; region.w as usize * region.h as usize * 4],
                width: region.w as u32,
                height: region.h as u32,
            })
        };
        let mut preview = Preview::default();
        session.press(Point::new(5.0, 5.0));
        preview.update(&session, 200, 100, read);
        session.drag(Point::new(190.0, 90.0));
        preview.update(&session, 200, 100, read);
        assert_eq!(reads.get(), 2);
        session.release();
        session.tool = Tool::Rect;
        session.press(Point::new(10.0, 10.0));
        preview.update(&session, 200, 100, read);
        assert_eq!((reads.get(), preview.0.len()), (2, 2));

        let mut list = DrawList::default();
        preview.draw(&mut list, Point::default());
        assert_ne!(list, DrawList::default());
        session.undo();
        session.undo();
        preview.update(&Session::default(), 200, 100, read);
        assert!(preview.0.is_empty());
    }
}
