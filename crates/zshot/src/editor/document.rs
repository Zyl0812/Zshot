//! Annotations and the editing session: tools, dragging, text drafts, undo.
//!
//! Coordinates are pixels of the edited image, independent of zoom and monitor.

use std::collections::HashSet;

use crate::config::{AnnotationConfig, DEFAULT_STROKE_ARGB};
use crate::editor::toolbar::Item;
use crate::geom::{Point, Rect};

const MAX_HISTORY: usize = 80;
pub const TEXT_FONT_SIZE: f32 = 20.0;
/// Shapes smaller than this in both directions are accidental clicks.
const MIN_KEEP: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Rect,
    Arrow,
    Pen,
    Mosaic,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Rect,
    Arrow { start: Point, end: Point },
    Pen { points: Vec<Point> },
    Mosaic { points: Vec<Point>, block: i32 },
    Text { text: String, font_size: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub id: u64,
    pub bounds: Rect,
    pub stroke: u32,
    pub stroke_width: f32,
    pub shape: Shape,
}

impl Element {
    fn for_each_point(&mut self, f: impl Fn(&mut Point)) {
        match &mut self.shape {
            Shape::Arrow { start, end } => {
                f(start);
                f(end);
            }
            Shape::Pen { points } | Shape::Mosaic { points, .. } => points.iter_mut().for_each(f),
            Shape::Rect | Shape::Text { .. } => {}
        }
    }

    pub fn move_by(&mut self, dx: f32, dy: f32) {
        self.bounds = self.bounds.offset(dx, dy);
        self.for_each_point(|p| *p = p.offset(dx, dy));
    }

    /// Scales everything, including stroke width, mosaic cells and font size, about the origin.
    pub fn scaled(&self, k: f32) -> Self {
        let mut out = self.clone();
        let Rect { x, y, w, h } = self.bounds;
        out.bounds = Rect::new(x * k, y * k, w * k, h * k);
        out.stroke_width *= k;
        out.for_each_point(|p| *p = Point::new(p.x * k, p.y * k));
        match &mut out.shape {
            Shape::Mosaic { block, .. } => *block = ((*block as f32 * k).round() as i32).max(2),
            Shape::Text { font_size, .. } => *font_size *= k,
            _ => {}
        }
        out
    }

    pub fn hit_test(&self, p: Point) -> bool {
        let tolerance = self.stroke_width.max(4.0);
        match &self.shape {
            Shape::Arrow { start, end } => distance_to_segment(p, *start, *end) <= tolerance,
            Shape::Pen { points } => {
                segments(points).any(|(a, b)| distance_to_segment(p, a, b) <= tolerance)
            }
            Shape::Mosaic { points, block } => {
                segments(points).any(|(a, b)| distance_to_segment(p, a, b) <= brush_radius(*block))
            }
            Shape::Rect | Shape::Text { .. } => self.bounds.contains(p),
        }
    }

    /// Moves the end that follows the pointer while the element is being drawn.
    fn drag_to(&mut self, start: Point, current: Point) {
        match &mut self.shape {
            Shape::Pen { points } | Shape::Mosaic { points, .. } => {
                points.push(current);
                self.bounds = bounds_of(points);
            }
            Shape::Arrow { end, .. } => {
                *end = current;
                self.bounds = bounds_of(&[start, current]);
            }
            Shape::Rect | Shape::Text { .. } => self.bounds = bounds_of(&[start, current]),
        }
    }

    fn is_accidental(&self) -> bool {
        let path = matches!(self.shape, Shape::Pen { .. } | Shape::Mosaic { .. });
        !path && self.bounds.w < MIN_KEEP && self.bounds.h < MIN_KEEP
    }
}

pub fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > f32::EPSILON {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a.offset(t * dx, t * dy))
}

/// The segments of a path. A single point is a segment of length zero.
pub fn segments(points: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    let dot = match points {
        [p] => Some((*p, *p)),
        _ => None,
    };
    dot.into_iter()
        .chain(points.windows(2).map(|pair| (pair[0], pair[1])))
}

/// The bounding box of `points`, at least one pixel wide and high.
fn bounds_of(points: &[Point]) -> Rect {
    let mut points = points.iter();
    let Some(first) = points.next() else {
        return Rect::default();
    };
    let (min, max) = points.fold((*first, *first), |(min, max), p| {
        (
            Point::new(min.x.min(p.x), min.y.min(p.y)),
            Point::new(max.x.max(p.x), max.y.max(p.y)),
        )
    });
    Rect::new(
        min.x,
        min.y,
        (max.x - min.x).max(1.0),
        (max.y - min.y).max(1.0),
    )
}

/// Tail and head of a filled arrow: a wedge that widens towards a triangular tip.
/// `None` when the arrow is too short to have a direction.
pub fn arrow_triangles(start: Point, end: Point, stroke: f32) -> Option<[[Point; 3]; 2]> {
    let len = start.distance(end);
    if len < 4.0 {
        return None;
    }
    let (ux, uy) = ((end.x - start.x) / len, (end.y - start.y) / len);
    let neck_half = (stroke.max(1.0) * 1.6 + 1.5).max(4.0).min(len * 0.12);
    let head_half = neck_half * 1.85;
    let head_len = (neck_half * 2.4)
        .min(len * 0.28)
        .max((len * 0.45).min(10.0));
    let neck = start.offset(ux * (len - head_len), uy * (len - head_len));
    let beside = |half: f32| neck.offset(-uy * half, ux * half);
    Some([
        [start, beside(neck_half), beside(-neck_half)],
        [end, beside(head_half), beside(-head_half)],
    ])
}

/// Half the width of the mosaic brush, which is three cells across.
fn brush_radius(block: i32) -> f32 {
    block as f32 * 1.5
}

/// The cells under a mosaic stroke, each once, as indices into a grid anchored at the image
/// origin. Anchoring to the image keeps overlapping strokes from shifting each other's cells.
pub fn mosaic_cells(points: &[Point], block: i32) -> Vec<(i32, i32)> {
    let size = block as f32;
    let radius = brush_radius(block);
    let cell = |v: f32| (v / size).floor() as i32;
    let mut seen = HashSet::new();
    let mut cells = Vec::new();
    for (a, b) in segments(points) {
        for y in cell(a.y.min(b.y) - radius)..=cell(a.y.max(b.y) + radius) {
            for x in cell(a.x.min(b.x) - radius)..=cell(a.x.max(b.x) + radius) {
                let center = Point::new((x as f32 + 0.5) * size, (y as f32 + 0.5) * size);
                if distance_to_segment(center, a, b) <= radius && seen.insert((x, y)) {
                    cells.push((x, y));
                }
            }
        }
    }
    cells
}

#[derive(Clone, Debug)]
enum Command {
    Add(Element),
    Remove { index: usize, element: Element },
    Clear(Vec<Element>),
    Move { id: u64, dx: f32, dy: f32 },
}

impl Command {
    fn apply(&self, elements: &mut Vec<Element>) {
        match self {
            Self::Add(element) => elements.push(element.clone()),
            Self::Remove { index, .. } => {
                elements.remove(*index);
            }
            Self::Clear(_) => elements.clear(),
            Self::Move { id, dx, dy } => move_element(elements, *id, *dx, *dy),
        }
    }

    /// Commands are undone in reverse order, so `elements` is as `apply` left it.
    fn revert(&self, elements: &mut Vec<Element>) {
        match self {
            Self::Add(_) => {
                elements.pop();
            }
            Self::Remove { index, element } => elements.insert(*index, element.clone()),
            Self::Clear(snapshot) => elements.clone_from(snapshot),
            Self::Move { id, dx, dy } => move_element(elements, *id, -dx, -dy),
        }
    }
}

fn move_element(elements: &mut [Element], id: u64, dx: f32, dy: f32) {
    if let Some(element) = elements.iter_mut().find(|e| e.id == id) {
        element.move_by(dx, dy);
    }
}

#[derive(Clone, Debug, Default)]
struct History {
    undo: Vec<Command>,
    redo: Vec<Command>,
}

impl History {
    fn execute(&mut self, elements: &mut Vec<Element>, command: Command) {
        command.apply(elements);
        self.undo.push(command);
        if self.undo.len() > MAX_HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn undo(&mut self, elements: &mut Vec<Element>) -> bool {
        let Some(command) = self.undo.pop() else {
            return false;
        };
        command.revert(elements);
        self.redo.push(command);
        true
    }

    fn redo(&mut self, elements: &mut Vec<Element>) -> bool {
        let Some(command) = self.redo.pop() else {
            return false;
        };
        command.apply(elements);
        self.undo.push(command);
        true
    }
}

/// Text that is being typed and not yet part of the document.
#[derive(Clone, Debug, Default)]
pub struct TextDraft {
    pub origin: Point,
    text: String,
    /// What the input method is composing; it always sits at the end.
    composition: String,
}

impl TextDraft {
    pub fn new(origin: Point) -> Self {
        Self {
            origin,
            ..Self::default()
        }
    }

    pub fn is_composing(&self) -> bool {
        !self.composition.is_empty()
    }

    pub fn content(&self) -> String {
        format!("{}{}", self.text, self.composition)
    }

    /// Inserts final text, replacing the composition.
    pub fn insert(&mut self, text: &str) {
        self.composition.clear();
        self.text.push_str(text);
    }

    pub fn compose(&mut self, composition: String) {
        self.composition = composition;
    }

    /// Returns whether a character was removed. During a composition the key belongs to the
    /// input method.
    pub fn backspace(&mut self) -> bool {
        !self.is_composing() && self.text.pop().is_some()
    }
}

/// What a press on the canvas asks the host to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// The session follows the pointer until it is released.
    Drag,
    /// The host should open a text draft here.
    BeginText,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub tool: Tool,
    pub stroke_width: f32,
    pub stroke_argb: u32,
    pub mosaic_block: i32,
    pub text: Option<TextDraft>,
    /// Whether the colour popup is open.
    pub color_open: bool,
    pub elements: Vec<Element>,
    pub selected: Option<u64>,
    draft: Option<Element>,
    history: History,
    next_id: u64,
    press: Point,
    dragging: bool,
    /// How far the selected element was dragged since the press.
    moved: Point,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            tool: Tool::Select,
            stroke_width: 4.0,
            stroke_argb: DEFAULT_STROKE_ARGB,
            mosaic_block: 16,
            text: None,
            color_open: false,
            elements: Vec::new(),
            selected: None,
            draft: None,
            history: History::default(),
            next_id: 1,
            press: Point::default(),
            dragging: false,
            moved: Point::default(),
        }
    }
}

impl Session {
    pub fn new(defaults: &AnnotationConfig) -> Self {
        Self {
            stroke_argb: defaults.stroke_argb(),
            stroke_width: defaults.clamped_stroke_width(),
            mosaic_block: defaults.clamped_mosaic_block() as i32,
            ..Self::default()
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.history.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.history.redo.is_empty()
    }

    /// The committed elements followed by the one being drawn.
    pub fn visible(&self) -> impl Iterator<Item = &Element> {
        self.elements.iter().chain(&self.draft)
    }

    fn execute(&mut self, command: Command) {
        self.history.execute(&mut self.elements, command);
    }

    fn new_element(&mut self, bounds: Rect, shape: Shape) -> Element {
        let id = self.next_id;
        self.next_id += 1;
        Element {
            id,
            bounds,
            stroke: self.stroke_argb,
            stroke_width: self.stroke_width,
            shape,
        }
    }

    pub fn press(&mut self, at: Point) -> Press {
        self.press = at;
        self.moved = Point::default();
        self.dragging = self.tool != Tool::Text;
        let shape = match self.tool {
            Tool::Select => {
                self.selected = self
                    .elements
                    .iter()
                    .rev()
                    .find(|e| e.hit_test(at))
                    .map(|e| e.id);
                return Press::Drag;
            }
            Tool::Text => return Press::BeginText,
            Tool::Rect => Shape::Rect,
            Tool::Arrow => Shape::Arrow { start: at, end: at },
            Tool::Pen => Shape::Pen { points: vec![at] },
            Tool::Mosaic => Shape::Mosaic {
                points: vec![at],
                block: self.mosaic_block,
            },
        };
        self.draft = Some(self.new_element(Rect::new(at.x, at.y, 1.0, 1.0), shape));
        Press::Drag
    }

    pub fn drag(&mut self, to: Point) {
        if !self.dragging {
            return;
        }
        if let Some(draft) = &mut self.draft {
            draft.drag_to(self.press, to);
        } else if let Some(id) = self.selected {
            let (dx, dy) = (to.x - self.press.x, to.y - self.press.y);
            move_element(&mut self.elements, id, dx, dy);
            self.moved = self.moved.offset(dx, dy);
            self.press = to;
        }
    }

    pub fn release(&mut self) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        if let Some(draft) = self.draft.take() {
            if !draft.is_accidental() {
                self.execute(Command::Add(draft));
            }
        } else if let Some(id) = self.selected
            && self.moved != Point::default()
        {
            let Point { x: dx, y: dy } = self.moved;
            // The drag already moved the element; take that back so the command can redo it.
            move_element(&mut self.elements, id, -dx, -dy);
            self.execute(Command::Move { id, dx, dy });
        }
    }

    pub fn add_text(&mut self, at: Point, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let width = (text.chars().count() as f32 * 12.0).max(40.0);
        let shape = Shape::Text {
            text: text.into(),
            font_size: TEXT_FONT_SIZE,
        };
        let element = self.new_element(Rect::new(at.x, at.y, width, 28.0), shape);
        self.execute(Command::Add(element));
    }

    /// Turns the text being typed, if any, into an element.
    pub fn commit_text(&mut self) {
        if let Some(draft) = self.text.take() {
            self.add_text(draft.origin, &draft.content());
        }
    }

    /// Finishes whatever is being drawn or typed.
    pub fn commit_drafts(&mut self) {
        self.release();
        self.commit_text();
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(id) = self.selected.take() else {
            return false;
        };
        let Some(index) = self.elements.iter().position(|e| e.id == id) else {
            return false;
        };
        let element = self.elements[index].clone();
        self.execute(Command::Remove { index, element });
        true
    }

    pub fn undo(&mut self) -> bool {
        self.selected = None;
        self.history.undo(&mut self.elements)
    }

    pub fn redo(&mut self) -> bool {
        self.selected = None;
        self.history.redo(&mut self.elements)
    }

    pub fn clear(&mut self) {
        self.selected = None;
        self.draft = None;
        self.execute(Command::Clear(self.elements.clone()));
    }

    /// Handles the buttons that work the same everywhere. Returns `false` for the ones the
    /// host has to handle: complete, cancel, save, OCR and so on.
    pub fn click_toolbar(&mut self, item: Item) -> bool {
        if matches!(item, Item::Undo | Item::Redo | Item::Cancel) {
            // The first click only discards the text being typed.
            if self.text.take().is_some() {
                return true;
            }
        } else {
            self.commit_text();
        }
        self.color_open = item == Item::Color && !self.color_open;
        if let Some(tool) = item.tool() {
            self.draft = None;
            self.dragging = false;
            self.tool = tool;
            return true;
        }
        match item {
            Item::Color => {}
            Item::Undo => {
                self.undo();
            }
            Item::Redo => {
                self.redo();
            }
            Item::Clear => self.clear(),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: f32, y: f32) -> Point {
        Point::new(x, y)
    }

    fn session(tool: Tool) -> Session {
        Session {
            tool,
            ..Session::default()
        }
    }

    fn draw(session: &mut Session, from: Point, to: Point) {
        assert_eq!(session.press(from), Press::Drag);
        session.drag(to);
        session.release();
    }

    #[test]
    fn dragging_a_rect_adds_it() {
        let mut s = session(Tool::Rect);
        draw(&mut s, pt(10.0, 10.0), pt(40.0, 30.0));
        assert_eq!(s.elements.len(), 1);
        assert_eq!(s.elements[0].shape, Shape::Rect);
        assert_eq!(s.elements[0].bounds, Rect::new(10.0, 10.0, 30.0, 20.0));
    }

    #[test]
    fn accidental_clicks_only_leave_pen_dots() {
        for (tool, kept) in [
            (Tool::Rect, 0),
            (Tool::Arrow, 0),
            (Tool::Pen, 1),
            (Tool::Mosaic, 1),
        ] {
            let mut s = session(tool);
            draw(&mut s, pt(5.0, 5.0), pt(5.5, 5.5));
            assert_eq!(s.elements.len(), kept, "{tool:?}");
        }
    }

    #[test]
    fn tools_create_their_shapes() {
        let mut s = session(Tool::Arrow);
        draw(&mut s, pt(0.0, 0.0), pt(20.0, 0.0));
        let arrow = Shape::Arrow {
            start: pt(0.0, 0.0),
            end: pt(20.0, 0.0),
        };
        assert_eq!(s.elements[0].shape, arrow);
        s.tool = Tool::Mosaic;
        draw(&mut s, pt(0.0, 10.0), pt(32.0, 42.0));
        let mosaic = Shape::Mosaic {
            points: vec![pt(0.0, 10.0), pt(32.0, 42.0)],
            block: 16,
        };
        assert_eq!(s.elements[1].shape, mosaic);
        s.tool = Tool::Text;
        assert_eq!(s.press(pt(50.0, 50.0)), Press::BeginText);
        assert!(!s.dragging);
    }

    #[test]
    fn undo_and_redo_restore_the_document() {
        let mut s = session(Tool::Rect);
        draw(&mut s, pt(10.0, 10.0), pt(50.0, 50.0));
        draw(&mut s, pt(60.0, 10.0), pt(90.0, 50.0));
        let mut states = vec![s.elements.clone()];
        s.tool = Tool::Select;
        draw(&mut s, pt(20.0, 20.0), pt(35.0, 40.0));
        assert_eq!(s.elements[0].bounds.origin(), pt(25.0, 30.0));
        states.push(s.elements.clone());
        assert!(s.delete_selected());
        assert_eq!(s.elements.len(), 1);
        states.push(s.elements.clone());
        s.clear();
        states.push(s.elements.clone());

        for state in states.iter().rev().skip(1) {
            assert!(s.undo());
            assert_eq!(&s.elements, state);
        }
        for state in &states[1..] {
            assert!(s.redo());
            assert_eq!(&s.elements, state);
        }
        assert!(!s.redo());
    }

    #[test]
    fn drawing_discards_the_redo_history() {
        let mut s = session(Tool::Rect);
        draw(&mut s, pt(0.0, 0.0), pt(10.0, 10.0));
        s.undo();
        assert!(s.can_redo());
        draw(&mut s, pt(20.0, 20.0), pt(40.0, 40.0));
        assert!(!s.can_redo());
        assert_eq!(s.elements.len(), 1);
    }

    #[test]
    fn history_is_capped() {
        let mut s = session(Tool::Rect);
        for i in 0..95 {
            let x = i as f32;
            draw(&mut s, pt(x, 0.0), pt(x + 10.0, 10.0));
        }
        let undone = std::iter::repeat_with(|| s.undo())
            .take_while(|undone| *undone)
            .count();
        assert_eq!((undone, s.elements.len()), (MAX_HISTORY, 95 - MAX_HISTORY));
    }

    #[test]
    fn text_width_counts_characters_and_blank_text_is_ignored() {
        let mut s = Session::default();
        s.add_text(pt(0.0, 0.0), "你好");
        s.add_text(pt(0.0, 0.0), "ab");
        s.add_text(pt(0.0, 0.0), "   ");
        assert_eq!(s.elements.len(), 2);
        assert_eq!(s.elements[0].bounds, s.elements[1].bounds);
    }

    #[test]
    fn arrow_tapers_towards_a_wider_head() {
        let [[tail, neck_l, neck_r], [tip, head_l, head_r]] =
            arrow_triangles(pt(0.0, 0.0), pt(100.0, 0.0), 3.0).unwrap();
        assert_eq!((tail, tip), (pt(0.0, 0.0), pt(100.0, 0.0)));
        assert!(neck_l.distance(neck_r) >= 8.0);
        assert!(head_l.distance(head_r) > neck_l.distance(neck_r) + 2.0);
        assert!(neck_l.x > 40.0 && neck_l.x < 100.0);
        assert!(head_l.y > 0.0 && head_r.y < 0.0);

        let [_, [tip, left, right]] = arrow_triangles(pt(0.0, 0.0), pt(10.0, 0.0), 4.0).unwrap();
        assert!(left.distance(right) <= (tip.x - left.x) * 2.0);
        assert!(arrow_triangles(pt(1.0, 1.0), pt(1.4, 1.0), 3.0).is_none());
    }

    #[test]
    fn mosaic_cells_follow_the_image_grid() {
        let cells = |x: f32| mosaic_cells(&[pt(x, 100.0), pt(x + 50.0, 100.0)], 16);
        let shifted: HashSet<_> = cells(0.0).iter().map(|(x, y)| (x + 2, *y)).collect();
        assert_eq!(shifted, cells(32.0).into_iter().collect());

        let doubled = mosaic_cells(&[pt(50.0, 50.0), pt(80.0, 50.0), pt(50.0, 50.0)], 16);
        let unique: HashSet<_> = doubled.iter().collect();
        assert_eq!(doubled.len(), unique.len());
        assert!(mosaic_cells(&[], 16).is_empty());
    }

    #[test]
    fn scaling_covers_every_measure() {
        let mut s = session(Tool::Mosaic);
        draw(&mut s, pt(10.0, 20.0), pt(40.0, 60.0));
        let half = s.elements[0].scaled(0.5);
        assert_eq!(half.bounds, Rect::new(5.0, 10.0, 15.0, 20.0));
        assert_eq!(half.stroke_width, 2.0);
        let shape = Shape::Mosaic {
            points: vec![pt(5.0, 10.0), pt(20.0, 30.0)],
            block: 8,
        };
        assert_eq!(half.shape, shape);
        assert_eq!(s.elements[0].scaled(1.0), s.elements[0]);
    }

    #[test]
    fn composition_is_replaced_by_the_committed_text() {
        let mut d = TextDraft::new(pt(10.0, 20.0));
        d.insert("A");
        d.compose("ni".into());
        assert_eq!(d.content(), "Ani");
        assert!(!d.backspace(), "the key belongs to the input method");
        d.insert("你好");
        assert_eq!(d.content(), "A你好");
        assert!(d.backspace());
        assert_eq!(d.content(), "A你");
    }

    #[test]
    fn hit_testing_follows_the_drawn_path() {
        let element = |stroke_width, shape| Element {
            id: 1,
            bounds: Rect::default(),
            stroke: 0,
            stroke_width,
            shape,
        };
        let arrow = element(
            4.0,
            Shape::Arrow {
                start: pt(10.0, 10.0),
                end: pt(100.0, 10.0),
            },
        );
        assert!(arrow.hit_test(pt(50.0, 12.0)) && !arrow.hit_test(pt(50.0, 30.0)));
        let pen = element(
            4.0,
            Shape::Pen {
                points: vec![pt(0.0, 0.0), pt(20.0, 20.0)],
            },
        );
        assert!(pen.hit_test(pt(10.0, 11.0)) && !pen.hit_test(pt(0.0, 20.0)));
        let mosaic = element(
            1.0,
            Shape::Mosaic {
                points: vec![pt(50.0, 50.0)],
                block: 16,
            },
        );
        assert!(mosaic.hit_test(pt(70.0, 50.0)) && !mosaic.hit_test(pt(80.0, 50.0)));
    }

    #[test]
    fn toolbar_clicks_commit_or_discard_text() {
        let typing = || {
            let mut s = Session::default();
            let mut draft = TextDraft::new(pt(10.0, 10.0));
            draft.insert("draft");
            s.text = Some(draft);
            s
        };
        let mut s = typing();
        assert!(s.click_toolbar(Item::Cancel));
        assert!(s.text.is_none() && s.elements.is_empty());
        assert!(
            !s.click_toolbar(Item::Cancel),
            "nothing left to discard: the host closes"
        );

        let mut s = typing();
        assert!(s.click_toolbar(Item::Arrow));
        assert_eq!((s.tool, s.elements.len()), (Tool::Arrow, 1));
        assert!(s.click_toolbar(Item::Color) && s.color_open);
        assert!(s.click_toolbar(Item::Undo) && !s.color_open);
        assert!(s.elements.is_empty());
        assert!(!s.click_toolbar(Item::Complete));
    }

    #[test]
    fn committing_drafts_keeps_stroke_and_text() {
        let mut s = session(Tool::Rect);
        s.press(pt(4.0, 4.0));
        s.drag(pt(40.0, 40.0));
        let mut draft = TextDraft::new(pt(5.0, 50.0));
        draft.compose("half typed".into());
        s.text = Some(draft);
        s.commit_drafts();
        assert_eq!(s.elements.len(), 2);
    }
}
