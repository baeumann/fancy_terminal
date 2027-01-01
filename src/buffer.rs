//! Scrollback: styled lines, soft wrapping, `\r` rewriting, and the typewriter queue.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;

use crate::ansi::Style;

/// Lines kept in the scrollback.
pub const MAX_LINES: usize = 50_000;
/// A "line" longer than this is broken, so one endless line cannot slow everything down.
const MAX_LINE_CHARS: usize = 8_000;
const TAB: usize = 8;

pub fn char_cells(c: char) -> usize {
    if (' '..='~').contains(&c) {
        1
    } else {
        c.width().unwrap_or(0)
    }
}

pub fn str_cells(s: &str) -> usize {
    s.chars().map(char_cells).sum()
}

#[derive(Default, Clone)]
pub struct Line {
    pub text: String,
    /// (end byte, style); the runs cover `text` completely and in order.
    pub runs: Vec<(u32, Style)>,
    chars: u32,
    cells: u32,
    rows: u32,
}

impl Line {
    fn push(&mut self, c: char, style: Style) {
        self.text.push(c);
        self.chars += 1;
        self.cells += char_cells(c) as u32;
        let end = self.text.len() as u32;
        match self.runs.last_mut() {
            Some(last) if last.1 == style => last.0 = end,
            _ => self.runs.push((end, style)),
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.runs.clear();
        self.chars = 0;
        self.cells = 0;
    }

    pub fn style_at(&self, byte: usize) -> Style {
        let i = self.runs.partition_point(|r| r.0 as usize <= byte);
        self.runs.get(i).map(|r| r.1).unwrap_or_default()
    }

    /// Byte ranges of the visual rows at `cols` cells, breaking at spaces where possible.
    pub fn wrap(&self, cols: usize) -> Vec<(usize, usize)> {
        let cols = cols.max(2);
        if self.cells as usize <= cols {
            return vec![(0, self.text.len())];
        }
        let mut rows = Vec::new();
        let mut start = 0;
        let mut width = 0;
        let mut space: Option<(usize, usize)> = None; // (byte after a space, width up to it)
        for (i, c) in self.text.char_indices() {
            let w = char_cells(c);
            if width + w > cols && i > start {
                match space {
                    // a space that is itself overflowing just ends the row here
                    Some((at, used)) if at > start && c != ' ' => {
                        rows.push((start, at));
                        start = at;
                        width -= used;
                    }
                    _ => {
                        rows.push((start, i));
                        start = i;
                        width = 0;
                    }
                }
                space = None;
                if width + w > cols && i > start {
                    rows.push((start, i));
                    start = i;
                    width = 0;
                }
            }
            width += w;
            if c == ' ' {
                space = Some((i + 1, width));
            }
        }
        rows.push((start, self.text.len()));
        rows
    }

    fn row_count(&self, cols: usize) -> u32 {
        if self.cells as usize <= cols.max(2) {
            1
        } else {
            self.wrap(cols).len() as u32
        }
    }
}

/// A position in the scrollback: absolute line number and byte offset in it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Pos {
    pub line: u64,
    pub byte: usize,
}

pub struct Buffer {
    lines: VecDeque<Line>,
    /// Absolute number of `lines[0]`.
    base: u64,
    cols: usize,
    total_rows: usize,
    pending_cr: bool,
    max_lines: usize,
}

impl Buffer {
    pub fn new(cols: usize) -> Self {
        let mut b = Buffer {
            lines: VecDeque::new(),
            base: 0,
            cols,
            total_rows: 0,
            pending_cr: false,
            max_lines: MAX_LINES,
        };
        b.push_line();
        b
    }

    pub fn clear(&mut self) {
        let next = self.base + self.lines.len() as u64;
        self.lines.clear();
        self.base = next;
        self.total_rows = 0;
        self.pending_cr = false;
        self.push_line();
    }

    fn push_line(&mut self) {
        self.lines.push_back(Line {
            rows: 1,
            ..Line::default()
        });
        self.total_rows += 1;
        if self.lines.len() > self.max_lines {
            if let Some(old) = self.lines.pop_front() {
                self.total_rows -= old.rows as usize;
                self.base += 1;
            }
        }
    }

    fn finish_line(&mut self) {
        let cols = self.cols;
        if let Some(line) = self.lines.back_mut() {
            let rows = line.row_count(cols);
            self.total_rows = self.total_rows + rows as usize - line.rows as usize;
            line.rows = rows;
        }
    }

    pub fn write(&mut self, text: &str, style: Style) {
        for c in text.chars() {
            match c {
                '\n' => {
                    self.pending_cr = false;
                    self.finish_line();
                    self.push_line();
                }
                '\r' => self.pending_cr = true,
                _ => {
                    let line = self.lines.back_mut().expect("there is always a line");
                    if self.pending_cr {
                        // a lone \r rewrites the line (progress bars)
                        self.pending_cr = false;
                        line.clear();
                    }
                    if line.chars as usize >= MAX_LINE_CHARS {
                        self.finish_line();
                        self.push_line();
                    }
                    let line = self.lines.back_mut().expect("there is always a line");
                    if c == '\t' {
                        let n = TAB - (line.cells as usize % TAB);
                        for _ in 0..n {
                            line.push(' ', style);
                        }
                    } else {
                        line.push(c, style);
                    }
                }
            }
        }
        self.finish_line();
    }

    /// Replace a finished line (used for the values that arrive after the banner).
    pub fn replace_line(&mut self, line: u64, runs: &[(&str, Style)]) {
        let cols = self.cols;
        let Some(i) = line.checked_sub(self.base) else { return };
        let Some(l) = self.lines.get_mut(i as usize) else {
            return;
        };
        let old = l.rows;
        l.clear();
        for (text, style) in runs {
            for c in text.chars() {
                l.push(c, *style);
            }
        }
        l.rows = l.row_count(cols);
        self.total_rows = self.total_rows + l.rows as usize - old as usize;
    }

    pub fn set_cols(&mut self, cols: usize) {
        if cols == self.cols {
            return;
        }
        self.cols = cols;
        self.total_rows = 0;
        for l in &mut self.lines {
            l.rows = l.row_count(cols);
            self.total_rows += l.rows as usize;
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }
    pub fn first_line(&self) -> u64 {
        self.base
    }
    pub fn last_line(&self) -> u64 {
        self.base + self.lines.len() as u64 - 1
    }
    pub fn line(&self, n: u64) -> Option<&Line> {
        n.checked_sub(self.base).and_then(|i| self.lines.get(i as usize))
    }
    /// Rows to show: an empty last line (output ends with a newline) does not count.
    pub fn total_rows(&self) -> usize {
        let empty_tail = self.lines.back().is_some_and(|l| l.text.is_empty()) && self.lines.len() > 1;
        self.total_rows - usize::from(empty_tail)
    }

    /// (line, row inside it) of visual row `row` counted from the top.
    pub fn locate(&self, row: usize) -> (u64, usize) {
        // search from whichever end is nearer
        if row > self.total_rows / 2 {
            let mut below = self.total_rows;
            for (i, l) in self.lines.iter().enumerate().rev() {
                below -= l.rows as usize;
                if row >= below {
                    return (self.base + i as u64, (row - below).min(l.rows as usize - 1));
                }
            }
        } else {
            let mut above = 0;
            for (i, l) in self.lines.iter().enumerate() {
                if row < above + l.rows as usize {
                    return (self.base + i as u64, row - above);
                }
                above += l.rows as usize;
            }
        }
        (self.base, 0)
    }

    /// Visual row number (from the top) of row `sub` of line `n`.
    pub fn row_of(&self, n: u64, sub: usize) -> usize {
        if n < self.base {
            return 0;
        }
        let i = ((n - self.base) as usize).min(self.lines.len() - 1);
        let above: usize = if i > self.lines.len() / 2 {
            self.total_rows - self.lines.range(i..).map(|l| l.rows as usize).sum::<usize>()
        } else {
            self.lines.range(..i).map(|l| l.rows as usize).sum()
        };
        above + sub.min(self.lines[i].rows as usize - 1)
    }

    /// Plain text between two positions.
    pub fn text_between(&self, a: Pos, b: Pos) -> String {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let mut out = String::new();
        for n in a.line.max(self.base)..=b.line.min(self.last_line()) {
            let Some(l) = self.line(n) else { continue };
            let from = if n == a.line { a.byte.min(l.text.len()) } else { 0 };
            let to = if n == b.line {
                b.byte.min(l.text.len())
            } else {
                l.text.len()
            };
            out.push_str(l.text.get(from..to).unwrap_or(""));
            if n != b.line {
                out.push('\n');
            }
        }
        out
    }

    #[cfg(test)]
    pub fn plain(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn dump(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Queue of styled text that is typed into the buffer a few characters at a time.
#[derive(Default)]
pub struct Typewriter {
    queue: VecDeque<(String, Style, usize)>,
    chars: usize,
    last: Option<char>,
}

impl Typewriter {
    pub fn push(&mut self, text: impl Into<String>, style: Style) {
        let text: String = text.into();
        if text.is_empty() {
            return;
        }
        let n = text.chars().count();
        self.chars += n;
        self.last = text.chars().last();
        self.queue.push_back((text, style, n));
    }

    pub fn is_idle(&self) -> bool {
        self.chars == 0
    }

    pub fn ensure_newline(&mut self) {
        if self.last.is_some_and(|c| c != '\n') {
            self.push("\n", Style::default());
        }
    }

    pub fn discard(&mut self) {
        *self = Typewriter::default();
    }

    /// One 8 ms step. Short output is typed, big dumps are flushed at once.
    pub fn tick(&mut self, buf: &mut Buffer) {
        let mut budget = match self.chars {
            0 => return,
            n if n > 4000 => n,
            n if n > 800 => 500,
            n if n > 200 => 60,
            n if n > 50 => 8,
            _ => 2,
        };
        while budget > 0 {
            let Some((text, style, n)) = self.queue.front_mut() else {
                break;
            };
            if *n <= budget {
                buf.write(text, *style);
                budget -= *n;
                self.chars -= *n;
                self.queue.pop_front();
            } else {
                let at = text.char_indices().nth(budget).map(|(i, _)| i).unwrap_or(text.len());
                buf.write(&text[..at], *style);
                text.drain(..at);
                *n -= budget;
                self.chars -= budget;
                budget = 0;
            }
        }
    }

    pub fn flush(&mut self, buf: &mut Buffer) {
        while let Some((text, style, _)) = self.queue.pop_front() {
            buf.write(&text, style);
        }
        self.chars = 0;
    }

    pub fn pending(&self) -> usize {
        self.chars
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carriage_return_rewrites_and_crlf_does_not() {
        let mut b = Buffer::new(80);
        b.write("10%\r20%", Style::default());
        b.write("\r", Style::default());
        b.write("done\r\nnext", Style::default());
        assert_eq!(b.plain(), "done\nnext");
    }

    #[test]
    fn wraps_at_spaces_and_counts_rows() {
        let mut b = Buffer::new(10);
        b.write("hello world again\nabcdefghijklmnop", Style::default());
        let l = b.line(0).unwrap();
        let rows: Vec<&str> = l.wrap(10).iter().map(|&(a, z)| &l.text[a..z]).collect();
        assert_eq!(rows, ["hello ", "world ", "again"]);
        assert_eq!(b.total_rows(), 5);
        assert_eq!(b.locate(3), (1, 0));
        assert_eq!(b.row_of(1, 1), 4);
        b.set_cols(80);
        assert_eq!(b.total_rows(), 2);
    }

    #[test]
    fn scrollback_is_capped() {
        let mut b = Buffer::new(80);
        b.max_lines = 10;
        for i in 0..100 {
            b.write(&format!("{i}\n"), Style::default());
        }
        assert_eq!(b.total_rows(), 9);
        assert_eq!(b.line(b.last_line() - 1).unwrap().text, "99");
        assert_eq!(b.first_line(), 91);
    }

    #[test]
    fn typewriter_keeps_order_and_splits_utf8() {
        let mut b = Buffer::new(80);
        let mut t = Typewriter::default();
        t.push("λ→✓ab", Style::default());
        t.tick(&mut b);
        assert_eq!(b.plain(), "λ→");
        while !t.is_idle() {
            t.tick(&mut b);
        }
        assert_eq!(b.plain(), "λ→✓ab");
    }
}
