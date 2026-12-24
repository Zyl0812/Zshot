//! An editable line of text.

/// Positions are byte offsets that always lie between two characters.
#[derive(Clone, Debug, Default)]
pub struct TextField {
    text: String,
    cursor: usize,
    /// The other end of the selection.
    anchor: usize,
    /// What the input method is composing at the cursor.
    composition: String,
    /// Shows dots instead of the text and does not let it be copied.
    masked: bool,
    placeholder: &'static str,
}

impl TextField {
    pub fn new(text: &str, placeholder: &'static str) -> Self {
        let mut field = Self {
            placeholder,
            ..Self::default()
        };
        field.set_text(text);
        field
    }

    pub fn masked(text: &str, placeholder: &'static str) -> Self {
        Self {
            masked: true,
            ..Self::new(text, placeholder)
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn placeholder(&self) -> &'static str {
        self.placeholder
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = text.into();
        self.composition.clear();
        self.move_to(self.text.len(), false);
    }

    fn selection(&self) -> std::ops::Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    /// The selected text, unless it is secret.
    pub fn selected(&self) -> Option<&str> {
        let selected = &self.text[self.selection()];
        (!self.masked && !selected.is_empty()).then_some(selected)
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    fn move_to(&mut self, position: usize, select: bool) {
        self.cursor = position;
        if !select {
            self.anchor = position;
        }
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    pub fn move_left(&mut self, select: bool) {
        let selection = self.selection();
        let to = if select || selection.is_empty() {
            self.previous()
        } else {
            selection.start
        };
        self.move_to(to, select);
    }

    pub fn move_right(&mut self, select: bool) {
        let selection = self.selection();
        let to = if select || selection.is_empty() {
            self.next()
        } else {
            selection.end
        };
        self.move_to(to, select);
    }

    pub fn move_home(&mut self, select: bool) {
        self.move_to(0, select);
    }

    pub fn move_end(&mut self, select: bool) {
        self.move_to(self.text.len(), select);
    }

    /// Replaces the selection. Line breaks become spaces.
    pub fn insert(&mut self, text: &str) {
        let line = text.replace('\r', "").replace('\n', " ");
        let selection = self.selection();
        let start = selection.start;
        self.text.replace_range(selection, &line);
        self.composition.clear();
        self.move_to(start + line.len(), false);
    }

    pub fn compose(&mut self, composition: String) {
        self.composition = composition;
    }

    /// Deletes the selection, or else the character before the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.selection().is_empty() {
            self.anchor = self.previous();
        }
        self.delete_selection()
    }

    /// Deletes the selection, or else the character after the cursor.
    pub fn delete(&mut self) -> bool {
        if self.selection().is_empty() {
            self.anchor = self.next();
        }
        self.delete_selection()
    }

    pub fn delete_selection(&mut self) -> bool {
        let selection = self.selection();
        if selection.is_empty() {
            return false;
        }
        self.move_to(selection.start, false);
        self.text.replace_range(selection, "");
        true
    }

    fn shown(&self, text: &str) -> String {
        if self.masked {
            "•".repeat(text.chars().count())
        } else {
            text.into()
        }
    }

    /// Everything that is visible, including the composition.
    pub fn display(&self) -> String {
        let (before, after) = self.text.split_at(self.cursor);
        self.shown(&format!("{before}{}{after}", self.composition))
    }

    /// What is displayed to the left of the caret.
    pub fn display_before_cursor(&self) -> String {
        self.shown(&format!(
            "{}{}",
            &self.text[..self.cursor],
            self.composition
        ))
    }

    /// What is displayed to the left of the selection and up to its end, if there is one.
    pub fn display_selection(&self) -> Option<(String, String)> {
        let selection = self.selection();
        let up_to = |end: usize| self.shown(&self.text[..end]);
        (!selection.is_empty()).then(|| (up_to(selection.start), up_to(selection.end)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_deleting_respects_characters() {
        let mut field = TextField::new("abc", "hint");
        field.insert("中文");
        assert_eq!(field.text(), "abc中文");
        assert!(field.backspace());
        field.move_left(false);
        field.move_left(false);
        field.insert("X");
        assert_eq!(field.text(), "abXc中");
        assert!(field.delete());
        assert!(field.delete());
        assert!(!field.delete());
        assert_eq!(field.text(), "abX");
        field.move_home(false);
        assert!(!field.backspace());
    }

    #[test]
    fn selections_are_replaced_and_collapse() {
        let mut field = TextField::new("一二三", "");
        field.move_left(true);
        field.move_left(true);
        assert_eq!(field.selected(), Some("二三"));
        field.move_left(false);
        assert_eq!(
            (field.selected(), field.display_before_cursor()),
            (None, "一".into())
        );
        field.move_right(true);
        field.insert("a\r\nb");
        assert_eq!(field.text(), "一a b三");
        field.select_all();
        assert!(field.backspace());
        assert!(!field.backspace());
        assert_eq!(field.text(), "");
    }

    #[test]
    fn composition_is_shown_but_not_part_of_the_text() {
        let mut field = TextField::new("ab", "");
        field.move_left(false);
        field.compose("ni".into());
        assert_eq!((field.display(), field.text()), ("anib".into(), "ab"));
        assert_eq!(field.display_before_cursor(), "ani");
        field.insert("你");
        assert_eq!((field.display(), field.text()), ("a你b".into(), "a你b"));
    }

    #[test]
    fn secrets_are_neither_shown_nor_copied() {
        let mut field = TextField::masked("密钥1", "sk-...");
        field.select_all();
        assert_eq!((field.display(), field.selected()), ("•••".into(), None));
        assert_eq!(
            field.display_selection(),
            Some((String::new(), "•••".into()))
        );
        assert_eq!(field.text(), "密钥1");
    }
}
