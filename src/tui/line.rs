use super::keys::Edit;

/// The text of a prompt and where the cursor is in it (a byte offset, always
/// on a char boundary).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub text: String,
    at: usize,
}

impl Line {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self { at: text.len(), text }
    }

    /// For renaming: the cursor waits before the extension, like yazi and Finder.
    pub fn before_ext(name: &str, dir: bool) -> Self {
        let at = match name.rfind('.') {
            Some(i) if i > 0 && !dir => i,
            _ => name.len(),
        };
        Self { text: name.to_owned(), at }
    }

    pub fn insert_str(&mut self, s: &str) {
        self.text.insert_str(self.at, s);
        self.at += s.len();
    }

    pub fn set(&mut self, text: String) {
        self.at = text.len();
        self.text = text;
    }

    fn prev(&self, from: usize) -> usize {
        self.text[..from].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self, from: usize) -> usize {
        self.text[from..].chars().next().map_or(from, |c| from + c.len_utf8())
    }

    fn word_start(&self) -> usize {
        let before = &self.text[..self.at];
        let trimmed = before.trim_end_matches(|c: char| !c.is_alphanumeric());
        trimmed.rfind(|c: char| !c.is_alphanumeric()).map_or(0, |i| i + 1)
    }

    fn word_end(&self) -> usize {
        let after = &self.text[self.at..];
        let skip = after.len() - after.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let rest = &after[skip..];
        self.at + skip + rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len())
    }

    /// Back to the last space or slash, so ^W takes one path part at a time.
    fn rubout_start(&self) -> usize {
        let before = &self.text[..self.at];
        let trimmed = before.trim_end_matches([' ', '/']);
        trimmed.rfind([' ', '/']).map_or(0, |i| i + 1)
    }

    /// Apply one edit; true when the text changed.
    pub fn apply(&mut self, edit: Edit) -> bool {
        let before = self.text.len();
        match edit {
            Edit::Insert(c) => {
                self.text.insert(self.at, c);
                self.at += c.len_utf8();
                return true;
            }
            Edit::Backspace if self.at > 0 => {
                let from = self.prev(self.at);
                self.text.replace_range(from..self.at, "");
                self.at = from;
            }
            Edit::Delete if self.at < self.text.len() => {
                let to = self.next(self.at);
                self.text.replace_range(self.at..to, "");
            }
            Edit::Left => self.at = self.prev(self.at),
            Edit::Right => self.at = self.next(self.at),
            Edit::WordLeft => self.at = self.word_start(),
            Edit::WordRight => self.at = self.word_end(),
            Edit::Home => self.at = 0,
            Edit::End => self.at = self.text.len(),
            Edit::KillWord => {
                let from = self.rubout_start();
                self.text.replace_range(from..self.at, "");
                self.at = from;
            }
            Edit::KillStart => {
                self.text.replace_range(..self.at, "");
                self.at = 0;
            }
            Edit::KillEnd => self.text.truncate(self.at),
            _ => {}
        }
        self.text.len() != before
    }

    /// The text with a block cursor, scrolled to keep the cursor inside `width` columns.
    pub fn draw(&self, width: usize) -> String {
        let chars: Vec<char> = self.text.chars().collect();
        let cursor = self.text[..self.at].chars().count();
        let width = width.max(2);
        let start = (cursor + 1).saturating_sub(width);
        let mut out = String::new();
        for (i, &c) in chars.iter().enumerate().skip(start).take(width) {
            if i == cursor {
                out.push_str(&format!("\x1b[7m{c}\x1b[27m"));
            } else {
                out.push(c);
            }
        }
        if cursor == chars.len() {
            out.push_str("\x1b[7m \x1b[27m");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_like_readline() {
        let mut line = Line::before_ext("photo.jpeg", false);
        line.insert_str("-2");
        assert_eq!(line.text, "photo-2.jpeg");
        line.apply(Edit::End);
        line.apply(Edit::Backspace);
        assert_eq!(line.text, "photo-2.jpe");
        line.apply(Edit::Home);
        line.apply(Edit::Delete);
        assert_eq!(line.text, "hoto-2.jpe");
        line.apply(Edit::WordRight);
        line.apply(Edit::KillStart);
        assert_eq!(line.text, "-2.jpe");

        let mut path = Line::new("~/src/eyo/");
        path.apply(Edit::KillWord);
        assert_eq!(path.text, "~/src/");
        path.apply(Edit::Insert('é'));
        path.apply(Edit::Left);
        path.apply(Edit::Backspace);
        assert_eq!(path.text, "~/srcé", "multi-byte characters are one step");

        assert_eq!(Line::before_ext(".bashrc", false).at, 7, "a dotfile has no extension");
        assert_eq!(Line::before_ext("a.d", true).at, 3, "folders have no extension");
    }
}
