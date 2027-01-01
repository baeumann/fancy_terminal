//! The single-line editor at the bottom.

#[derive(Default)]
pub struct LineEdit {
    chars: Vec<char>,
    cursor: usize,
    anchor: Option<usize>,
    undo: Vec<(Vec<char>, usize)>,
    redo: Vec<(Vec<char>, usize)>,
    /// true while typing a run of characters, so undo removes the run
    typing: bool,
}

impl LineEdit {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
    pub fn len(&self) -> usize {
        self.chars.len()
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn chars(&self) -> &[char] {
        &self.chars
    }
    pub fn at_end(&self) -> bool {
        self.cursor == self.chars.len()
    }
    pub fn before_cursor(&self) -> String {
        self.chars[..self.cursor].iter().collect()
    }
    pub fn after_cursor(&self) -> String {
        self.chars[self.cursor..].iter().collect()
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        self.anchor
            .filter(|&a| a != self.cursor)
            .map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }
    pub fn selected_text(&self) -> Option<String> {
        self.selection().map(|(a, b)| self.chars[a..b].iter().collect())
    }

    fn snapshot(&mut self) {
        self.undo.push((self.chars.clone(), self.cursor));
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn set_text(&mut self, s: &str) {
        self.snapshot();
        self.typing = false;
        self.chars = s.chars().collect();
        self.cursor = self.chars.len();
        self.anchor = None;
    }

    /// Text and cursor position (in characters) in one go.
    pub fn set(&mut self, s: &str, cursor: usize) {
        self.set_text(s);
        self.cursor = cursor.min(self.chars.len());
    }

    pub fn clear(&mut self) {
        if !self.chars.is_empty() {
            self.set_text("");
        }
    }

    /// Forget the undo history (after a command was submitted).
    pub fn reset(&mut self) {
        *self = LineEdit::default();
    }

    fn remove_selection(&mut self) -> bool {
        match self.selection() {
            Some((a, b)) => {
                self.chars.drain(a..b);
                self.cursor = a;
                self.anchor = None;
                true
            }
            None => false,
        }
    }

    pub fn insert(&mut self, s: &str) {
        let new: Vec<char> = s
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        if new.is_empty() {
            return;
        }
        let single = new.len() == 1 && new[0] != ' ';
        if !(self.typing && single && self.selection().is_none()) {
            self.snapshot();
        }
        self.typing = single;
        self.remove_selection();
        for c in new {
            self.chars.insert(self.cursor, c);
            self.cursor += 1;
        }
        self.anchor = None;
    }

    fn word_left(&self) -> usize {
        let mut i = self.cursor;
        while i > 0 && self.chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !self.chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }
    fn word_right(&self) -> usize {
        let mut i = self.cursor;
        let n = self.chars.len();
        while i < n && !self.chars[i].is_whitespace() {
            i += 1;
        }
        while i < n && self.chars[i].is_whitespace() {
            i += 1;
        }
        i
    }

    pub fn move_to(&mut self, pos: usize, select: bool) {
        if select {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = pos.min(self.chars.len());
        self.typing = false;
    }

    pub fn left(&mut self, word: bool, select: bool) {
        let pos = match self.selection() {
            Some((a, _)) if !select => a,
            _ if word => self.word_left(),
            _ => self.cursor.saturating_sub(1),
        };
        self.move_to(pos, select);
    }
    pub fn right(&mut self, word: bool, select: bool) {
        let pos = match self.selection() {
            Some((_, b)) if !select => b,
            _ if word => self.word_right(),
            _ => self.cursor + 1,
        };
        self.move_to(pos, select);
    }
    pub fn home(&mut self, select: bool) {
        self.move_to(0, select);
    }
    pub fn end(&mut self, select: bool) {
        self.move_to(self.chars.len(), select);
    }
    pub fn select_all(&mut self) {
        self.cursor = 0;
        self.move_to(self.chars.len(), true);
    }

    fn delete_range(&mut self, a: usize, b: usize) {
        if a >= b {
            return;
        }
        self.snapshot();
        self.typing = false;
        self.chars.drain(a..b);
        self.cursor = a;
        self.anchor = None;
    }

    pub fn backspace(&mut self, word: bool) {
        if let Some((a, b)) = self.selection() {
            return self.delete_range(a, b);
        }
        let from = if word {
            self.word_left()
        } else {
            self.cursor.saturating_sub(1)
        };
        self.delete_range(from, self.cursor);
    }
    pub fn delete(&mut self, word: bool) {
        if let Some((a, b)) = self.selection() {
            return self.delete_range(a, b);
        }
        let to = if word {
            self.word_right()
        } else {
            (self.cursor + 1).min(self.chars.len())
        };
        self.delete_range(self.cursor, to);
    }
    /// Ctrl+W
    pub fn delete_word_back(&mut self) {
        let from = self.word_left();
        self.delete_range(from, self.cursor);
    }
    /// Ctrl+K
    pub fn kill_to_end(&mut self) {
        self.delete_range(self.cursor, self.chars.len());
    }
    /// Remove the selection (for cut).
    pub fn cut(&mut self) {
        if let Some((a, b)) = self.selection() {
            self.delete_range(a, b);
        }
    }

    pub fn undo(&mut self) {
        if let Some((c, p)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.chars, c), self.cursor));
            self.cursor = p;
            self.anchor = None;
            self.typing = false;
        }
    }
    pub fn redo(&mut self) {
        if let Some((c, p)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.chars, c), self.cursor));
            self.cursor = p;
            self.anchor = None;
            self.typing = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing() {
        let mut e = LineEdit::default();
        for c in "git commit".chars() {
            e.insert(&c.to_string());
        }
        e.delete_word_back();
        assert_eq!(e.text(), "git ");
        e.undo();
        assert_eq!(e.text(), "git commit");
        e.home(false);
        e.right(true, false);
        e.kill_to_end();
        assert_eq!(e.text(), "git ");
        e.select_all();
        e.insert("a\nb");
        assert_eq!(e.text(), "a b");
    }
}
