//! Layout and painting of the window, and the mapping from mouse positions back to things.

use std::time::Instant;

use super::font::{Fonts, Metrics};
use super::ripple::Ripples;
use super::{premultiply, round_rect_distance, Canvas, Clip, Rect};
use crate::ansi::{self, mix, Color, Style};
use crate::buffer::{char_cells, str_cells, Pos};
use crate::terminal::{Prompt, Ripple, Terminal, SPINNER};

const MARGIN: f32 = 10.0;
const RADIUS: f32 = 12.0;
const PLACEHOLDER: &str = "type a command...";
const RUNNING_HINT: &str = "running · Enter sends input · Ctrl+C stops · Ctrl+D closes stdin";
const INPUT_OK: Color = 0xd0dde6;
const INPUT_BAD: Color = 0xe8808e;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Minimize,
    Maximize,
    Close,
    Title,
    Resize(Edge),
    Scrollbar,
    Output,
    Input,
    Nothing,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub margin: f32,
    pub radius: f32,
    pub window: Rect,
    pub title: Rect,
    pub minimize: Rect,
    pub maximize: Rect,
    pub close: Rect,
    /// where output text is drawn
    pub text: Rect,
    pub scrollbar: Rect,
    pub bars: Rect,
    pub prompt: Rect,
    pub input: Rect,
    pub line_height: f32,
    pub rows: usize,
    pub cols: usize,
}

pub struct Ui {
    pub fonts: Fonts,
    pub ripples: Ripples,
    pub scale: f32,
    /// maximized, full screen or a desktop without transparency: no margin, no round corners
    pub flush: bool,
    /// the system draws the frame and its shadow (macOS)
    pub native_frame: bool,
    pub maximized: bool,
    pub focused: bool,
    pub hover: Hit,
    pub layout: Layout,
    started: Instant,
    /// the cursor stays solid for a moment after each change
    pub blink_reset: Instant,
    input_scroll: usize,
    background: Vec<u32>,
    background_key: (usize, usize, u32, bool),
}

impl Ui {
    pub fn new(fonts: Fonts) -> Ui {
        let now = Instant::now();
        Ui {
            fonts,
            ripples: Ripples::default(),
            scale: 1.0,
            flush: false,
            native_frame: false,
            maximized: false,
            focused: true,
            hover: Hit::Nothing,
            layout: Layout::default(),
            started: now,
            blink_reset: now,
            input_scroll: 0,
            background: Vec::new(),
            background_key: (0, 0, 0, false),
        }
    }

    pub fn output_metrics(&self, term: &Terminal) -> Metrics {
        self.fonts
            .metrics((term.font_size as f32 * 4.0 / 3.0 * self.scale).round())
    }
    pub fn input_metrics(&self, term: &Terminal) -> Metrics {
        self.fonts
            .metrics(((term.font_size + 1) as f32 * 4.0 / 3.0 * self.scale).round())
    }

    /// Lay the window out for this size and tell the terminal how much text fits.
    pub fn arrange(&mut self, width: usize, height: usize, term: &mut Terminal) {
        let s = self.scale;
        let (w, h) = (width as f32, height as f32);
        let flush = self.flush || self.maximized || self.native_frame;
        let margin = if flush { 0.0 } else { (MARGIN * s).round() };
        let radius = if flush { 0.0 } else { RADIUS * s };
        let window = Rect::new(margin, margin, w - 2.0 * margin, h - 2.0 * margin);
        let title = Rect::new(window.x, window.y, window.w, (30.0 * s).round());
        let button = (24.0 * s).round();
        let by = title.y + ((title.h - button) / 2.0).floor();
        let close = Rect::new(window.right() - (6.0 * s).round() - button, by, button, button);
        let maximize = Rect {
            x: close.x - button,
            ..close
        };
        let minimize = Rect {
            x: maximize.x - button,
            ..close
        };

        let left = window.x + (14.0 * s).round();
        let right = window.right() - (14.0 * s).round();
        let top = title.bottom() + (6.0 * s).round();
        let bottom = window.bottom() - (10.0 * s).round();

        let im = self.input_metrics(term);
        let input_h = im.height + (16.0 * s).round() + 2.0;
        let prompt = Rect::new(left, bottom - input_h, (14.0 * s).round(), input_h);
        let input_x = prompt.right() + (6.0 * s).round();
        let input = Rect::new(input_x, prompt.y, (right - input_x).max(1.0), input_h);

        let bar_h = self.bar_height();
        let bars_h = bar_h * term.bars.len() as f32;
        let gap = (6.0 * s).round();
        let bars_top = input.y - if term.bars.is_empty() { 0.0 } else { gap + bars_h };
        let bars = Rect::new(left, bars_top, right - left, bars_h);

        let out = Rect::new(left, top, right - left, (bars_top - gap - top).max(0.0));
        let om = self.output_metrics(term);
        let line_height = (om.height * 1.16).round();
        let bar_w = (8.0 * s).round();
        let text = Rect::new(
            out.x + (2.0 * s).round(),
            out.y + (4.0 * s).round(),
            (out.w - (4.0 * s).round() - bar_w).max(om.cell),
            (out.h - (8.0 * s).round()).max(line_height),
        );
        let scrollbar = Rect::new(out.right() - bar_w, out.y, bar_w, out.h);
        let rows = ((text.h / line_height) as usize).max(1);
        let cols = ((text.w / om.cell) as usize).max(2);
        self.layout = Layout {
            width: w,
            height: h,
            margin,
            radius,
            window,
            title,
            minimize,
            maximize,
            close,
            text,
            scrollbar,
            bars,
            prompt,
            input,
            line_height,
            rows,
            cols,
        };
        term.buf.set_cols(cols);
        term.view_rows = rows;
    }

    fn bar_height(&self) -> f32 {
        let s = self.scale;
        self.fonts.metrics((10.0 * s).round()).height + (2.0 * s).round() * 2.0 + (12.0 * s).round()
    }

    // ── mouse ────────────────────────────────────────────────

    pub fn hit(&self, x: f32, y: f32, term: &Terminal) -> Hit {
        let l = &self.layout;
        if !self.native_frame {
            for (r, h) in [
                (l.minimize, Hit::Minimize),
                (l.maximize, Hit::Maximize),
                (l.close, Hit::Close),
            ] {
                if r.contains(x, y) {
                    return h;
                }
            }
        }
        if !self.maximized && !self.native_frame {
            let band = l.margin + (6.0 * self.scale).round();
            let (left, right) = (x < band, x >= l.width - band);
            let (top, bottom) = (y < band, y >= l.height - band);
            let edge = match (top, bottom, left, right) {
                (true, _, true, _) => Some(Edge::TopLeft),
                (true, _, _, true) => Some(Edge::TopRight),
                (_, true, true, _) => Some(Edge::BottomLeft),
                (_, true, _, true) => Some(Edge::BottomRight),
                (true, ..) => Some(Edge::Top),
                (_, true, ..) => Some(Edge::Bottom),
                (_, _, true, _) => Some(Edge::Left),
                (_, _, _, true) => Some(Edge::Right),
                _ => None,
            };
            // the scrollbar ends where the resize zone begins
            if let Some(e) = edge {
                return Hit::Resize(e);
            }
        }
        if l.title.contains(x, y) {
            return Hit::Title;
        }
        if l.scrollbar.grow(3.0 * self.scale).contains(x, y) && term.buf.total_rows() > l.rows {
            return Hit::Scrollbar;
        }
        if l.input.contains(x, y) {
            return Hit::Input;
        }
        if Rect::new(l.text.x, l.text.y, l.text.w, l.text.h)
            .grow(4.0 * self.scale)
            .contains(x, y)
        {
            return Hit::Output;
        }
        Hit::Nothing
    }

    /// The position in the scrollback under the mouse.
    pub fn output_pos(&self, x: f32, y: f32, term: &Terminal) -> Pos {
        let l = &self.layout;
        let om = self.output_metrics(term);
        let row = ((y - l.text.y) / l.line_height).floor() as i64 + term.scroll_top() as i64;
        if row < 0 {
            return Pos {
                line: term.buf.first_line(),
                byte: 0,
            };
        }
        if row as usize >= term.buf.total_rows() {
            let line = term.buf.last_line();
            return Pos {
                line,
                byte: term.buf.line(line).map_or(0, |l| l.text.len()),
            };
        }
        let (n, sub) = term.buf.locate(row as usize);
        let Some(line) = term.buf.line(n) else {
            return Pos { line: n, byte: 0 };
        };
        let rows = line.wrap(l.cols);
        let (start, end) = rows[sub.min(rows.len() - 1)];
        let target = ((x - l.text.x) / om.cell + 0.5).floor().max(0.0) as usize;
        let mut col = 0;
        for (i, c) in line.text[start..end].char_indices() {
            if col >= target {
                return Pos {
                    line: n,
                    byte: start + i,
                };
            }
            col += char_cells(c);
        }
        Pos { line: n, byte: end }
    }

    /// The word (double click) or line (triple click) around a position.
    pub fn expand_selection(&self, at: Pos, whole_line: bool, term: &Terminal) -> Option<(Pos, Pos)> {
        let text = &term.buf.line(at.line)?.text;
        let p = |byte| Pos { line: at.line, byte };
        if whole_line {
            return Some((p(0), p(text.len())));
        }
        let word = |c: char| c.is_alphanumeric() || "_-./\\~:".contains(c);
        let at = at.byte.min(text.len());
        let start = text[..at]
            .rfind(|c| !word(c))
            .map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
        let end = text[at..].find(|c| !word(c)).map_or(text.len(), |i| at + i);
        (end > start).then(|| (p(start), p(end)))
    }

    /// Character index in the input line under the mouse.
    pub fn input_index(&self, x: f32, term: &Terminal) -> usize {
        let m = self.input_metrics(term);
        let target = (x - self.layout.input.x - (8.0 * self.scale).round()) / m.cell + self.input_scroll as f32;
        let mut col = 0.0;
        for (i, &c) in term.input.chars().iter().enumerate() {
            let w = char_cells(c) as f32;
            if col + w / 2.0 >= target {
                return i;
            }
            col += w;
        }
        term.input.len()
    }

    /// Scroll so that the thumb's centre follows the mouse.
    pub fn drag_scrollbar(&self, y: f32, grab: f32, term: &mut Terminal) {
        let l = &self.layout;
        let total = term.buf.total_rows();
        let thumb = self.thumb(term);
        let space = (l.scrollbar.h - thumb.h).max(1.0);
        let t = ((y - grab - l.scrollbar.y) / space).clamp(0.0, 1.0);
        term.scroll_to((t * total.saturating_sub(l.rows) as f32).round() as usize);
    }

    pub fn thumb(&self, term: &Terminal) -> Rect {
        let l = &self.layout;
        let total = term.buf.total_rows().max(1);
        let h = (l.scrollbar.h * l.rows as f32 / total as f32)
            .max(24.0 * self.scale)
            .min(l.scrollbar.h);
        let span = total.saturating_sub(l.rows).max(1);
        let y = l.scrollbar.y + (l.scrollbar.h - h) * (term.scroll_top() as f32 / span as f32).min(1.0);
        Rect::new(l.scrollbar.x, y, l.scrollbar.w, h)
    }

    /// Cursor position, for placing the input method's window.
    pub fn cursor_rect(&self, term: &Terminal) -> Rect {
        let m = self.input_metrics(term);
        let col: usize = term.input.chars()[..term.input.cursor()]
            .iter()
            .map(|&c| char_cells(c))
            .sum();
        let x = self.layout.input.x + 8.0 * self.scale + col.saturating_sub(self.input_scroll) as f32 * m.cell;
        Rect::new(x, self.layout.input.y + 8.0 * self.scale, m.cell, m.height)
    }

    // ── effects ──────────────────────────────────────────────

    /// Start the waves the terminal asked for.
    pub fn take_ripples(&mut self, term: &mut Terminal, now: Instant) {
        if term.ripples.is_empty() {
            return;
        }
        let s = self.scale;
        let l = self.layout;
        let m = self.input_metrics(term);
        let (w, h) = (l.window.w / s, l.window.h / s);
        let y = (l.input.y + l.input.h / 2.0 - l.window.y) / s;
        for r in std::mem::take(&mut term.ripples) {
            match r {
                Ripple::Submit(raw) => {
                    // it starts under the last word that was typed
                    let trimmed = raw.trim_end();
                    let split = trimmed.rfind(' ').map_or(0, |i| i + 1);
                    let (before, word) = trimmed.split_at(split);
                    let cells = str_cells(before) as f32 + str_cells(word) as f32 / 2.0;
                    let x = (l.input.x - l.window.x + 8.0 * s + cells * m.cell).min(l.window.w) / s;
                    self.ripples.submit(x, y, w, h, now);
                }
                Ripple::Error => {
                    let x = (l.input.x - l.window.x) / s + 16.0;
                    self.ripples.spawn(x, y, w, h, ansi::rgb(235, 80, 100), 0.7, now);
                }
            }
        }
    }

    // ── painting ─────────────────────────────────────────────

    fn paint_background(&mut self, width: usize, height: usize) {
        let l = self.layout;
        let key = (
            width,
            height,
            l.radius.to_bits() ^ l.margin.to_bits().rotate_left(16),
            self.native_frame,
        );
        if key == self.background_key && self.background.len() == width * height {
            return;
        }
        self.background_key = key;
        self.background.clear();
        self.background.resize(width * height, 0);
        background(&mut self.background, width, height, &l, self.scale);
    }

    /// Only the input row changes while the cursor blinks and the border pulses.
    pub fn input_area(&self) -> Clip {
        let l = &self.layout;
        Clip::of(Rect::new(l.window.x, l.prompt.y - 2.0, l.window.w, l.prompt.h + 4.0)).intersect(Clip {
            x0: 0,
            y0: 0,
            x1: l.width as i32,
            y1: l.height as i32,
        })
    }

    /// Paint the window (or the part inside `damage`) into `px`.
    pub fn render(
        &mut self,
        px: &mut [u32],
        width: usize,
        height: usize,
        term: &mut Terminal,
        damage: Option<Clip>,
        now: Instant,
    ) {
        self.arrange(width, height, term);
        self.paint_background(width, height);
        let damage = damage.unwrap_or(Clip {
            x0: 0,
            y0: 0,
            x1: width as i32,
            y1: height as i32,
        });
        let mut canvas = Canvas::new(px, width, height);
        canvas.clip = damage;
        let damage = damage.intersect(canvas.clip);
        for y in damage.y0.max(0)..damage.y1.min(height as i32) {
            let start = y as usize * width + damage.x0.max(0) as usize;
            let end = y as usize * width + damage.x1.min(width as i32) as usize;
            canvas.px[start..end].copy_from_slice(&self.background[start..end]);
        }
        let l = self.layout;
        if self.ripples.active() {
            self.ripples.draw(&mut canvas, l.window, l.radius, self.scale, now);
        }
        self.title_bar(&mut canvas, term);
        self.output(&mut canvas, term);
        self.progress(&mut canvas, term);
        self.input_row(&mut canvas, term, now);
    }

    /// One line of text in the given box; returns the x position after it.
    #[allow(clippy::too_many_arguments)]
    fn label(
        &mut self,
        canvas: &mut Canvas,
        text: &str,
        x: f32,
        baseline: f32,
        m: Metrics,
        color: Color,
        alpha: u32,
        max_x: f32,
    ) -> f32 {
        let mut x = x;
        for c in text.chars() {
            let cells = char_cells(c);
            if x + cells as f32 * m.cell > max_x {
                break;
            }
            self.fonts.draw(canvas, c, x, baseline, m, cells, color, alpha, false);
            x += cells as f32 * m.cell;
        }
        x
    }

    fn title_bar(&mut self, canvas: &mut Canvas, term: &Terminal) {
        let l = self.layout;
        let s = self.scale;
        let m = self.fonts.metrics((11.0 * s).round());
        let baseline = (l.title.y + (l.title.h - m.height) / 2.0 + m.ascent).round();
        let left = if self.native_frame { 76.0 * s } else { 14.0 * s };
        self.label(
            canvas,
            &term.short_cwd(),
            l.title.x + left,
            baseline,
            m,
            ansi::FAINT,
            255,
            l.minimize.x - 8.0 * s,
        );
        let hair = Rect::new(l.title.x + 14.0 * s, l.title.bottom() - 1.0, l.title.w - 28.0 * s, 1.0);
        canvas.fill_rect(hair, 0xffffff, 14);
        if self.native_frame {
            return;
        }
        for (rect, hit) in [
            (l.minimize, Hit::Minimize),
            (l.maximize, Hit::Maximize),
            (l.close, Hit::Close),
        ] {
            let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            let hover = self.hover == hit;
            let close = hit == Hit::Close;
            if hover {
                let (c, a) = if close { (0xe6465a, 55) } else { (0xffffff, 18) };
                canvas.circle(cx, cy, 10.0 * s, c, a);
            }
            let color = match (hover, close) {
                (true, true) => 0xff91a0,
                (true, false) => 0x00ebd7,
                _ => 0x6e7d8c,
            };
            let w = 1.3 * s;
            let mut line = |a: (f32, f32), b: (f32, f32)| {
                canvas.line(
                    (cx + a.0 * s, cy + a.1 * s),
                    (cx + b.0 * s, cy + b.1 * s),
                    w,
                    color,
                    255,
                )
            };
            match hit {
                Hit::Minimize => line((-4.0, 3.0), (4.0, 3.0)),
                Hit::Maximize => {
                    let mut square = |x: f32, y: f32, side: f32| {
                        line((x, y), (x + side, y));
                        line((x + side, y), (x + side, y + side));
                        line((x + side, y + side), (x, y + side));
                        line((x, y + side), (x, y));
                    };
                    if self.maximized {
                        square(-4.0, -3.0, 6.0);
                        square(-2.0, -5.0, 6.0);
                    } else {
                        square(-4.0, -4.0, 8.0);
                    }
                }
                _ => {
                    line((-3.5, -3.5), (3.5, 3.5));
                    line((3.5, -3.5), (-3.5, 3.5));
                }
            }
        }
    }

    fn output(&mut self, canvas: &mut Canvas, term: &Terminal) {
        let l = self.layout;
        let m = self.output_metrics(term);
        let outer = canvas.clip;
        canvas.clip = outer.intersect(Clip::of(Rect::new(l.text.x - 2.0, l.text.y, l.text.w + 4.0, l.text.h)));
        let selection = term.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let top = term.scroll_top();
        if canvas.clip.y1 > canvas.clip.y0 && top < term.buf.total_rows() {
            let (mut n, mut sub) = term.buf.locate(top);
            let mut y = l.text.y;
            let pad = ((l.line_height - m.height) / 2.0).floor();
            'lines: while n <= term.buf.last_line() {
                let Some(line) = term.buf.line(n) else { break };
                for &(start, end) in line.wrap(l.cols).iter().skip(sub) {
                    if y >= l.text.bottom() {
                        break 'lines;
                    }
                    let baseline = y + pad + m.ascent;
                    let mut x = l.text.x;
                    let mut run = 0;
                    let mut style = Style::default();
                    let mut run_end = 0;
                    for (i, c) in line.text[start..end].char_indices() {
                        let byte = start + i;
                        while byte >= run_end && run < line.runs.len() {
                            run_end = line.runs[run].0 as usize;
                            style = line.runs[run].1;
                            run += 1;
                        }
                        let cells = char_cells(c);
                        if cells == 0 {
                            continue; // combining marks and variation selectors
                        }
                        let width = cells as f32 * m.cell;
                        let pos = Pos { line: n, byte };
                        let selected = selection.is_some_and(|(a, b)| pos >= a && pos < b);
                        if selected {
                            canvas.fill_rect(Rect::new(x, y, width, l.line_height), ansi::TEAL, 70);
                        }
                        let color = if selected { 0xffffff } else { style.color };
                        self.fonts
                            .draw(canvas, c, x, baseline, m, cells, color, 255, style.bold);
                        if style.underline {
                            let thick = self.scale.max(1.0).round();
                            canvas.fill_rect(Rect::new(x, baseline + 2.0, width, thick), color, 255);
                        }
                        x += width;
                    }
                    y += l.line_height;
                }
                sub = 0;
                n += 1;
            }
        }
        canvas.clip = outer;
        if term.buf.total_rows() > l.rows {
            let thumb = self.thumb(term);
            let (color, alpha) = if self.hover == Hit::Scrollbar {
                (ansi::TEAL, 140)
            } else {
                (ansi::rgb(70, 84, 98), 150)
            };
            canvas.fill_round(thumb, 4.0 * self.scale, color, alpha);
        }
    }

    fn progress(&mut self, canvas: &mut Canvas, term: &Terminal) {
        let l = self.layout;
        let s = self.scale;
        let m = self.fonts.metrics((10.0 * s).round());
        let mut y = l.bars.y;
        for bar in &term.bars {
            self.label(
                canvas,
                &bar.name,
                l.bars.x,
                y + m.ascent,
                m,
                ansi::FAINT,
                255,
                l.bars.right(),
            );
            y += m.height + (2.0 * s).round();
            let track = Rect::new(l.bars.x, y, l.bars.w, (12.0 * s).round());
            canvas.fill_round(track, 6.0 * s, 0x0a0b0d, 100);
            let w = track.w * (bar.value / 100.0).clamp(0.0, 1.0);
            if w >= 1.0 {
                let chunk = Rect { w, ..track };
                canvas.fill_round_with(chunk, 6.0 * s, |px, _| {
                    (mix(ansi::TEAL, ansi::VIOLET, (px - chunk.x) / chunk.w), 255.0)
                });
            }
            y += track.h + (2.0 * s).round();
        }
    }

    fn input_row(&mut self, canvas: &mut Canvas, term: &mut Terminal, now: Instant) {
        let l = self.layout;
        let s = self.scale;
        // prompt: λ, or a spinner while a command runs
        let pm = self.fonts.metrics((14.0 * s).round());
        let elapsed = now.saturating_duration_since(self.started);
        let (glyph, color) = if term.busy() {
            (
                SPINNER[(elapsed.as_millis() / 80) as usize % SPINNER.len()],
                ansi::VIOLET,
            )
        } else if term.prompt == Prompt::Ok {
            ('λ', ansi::TEAL)
        } else {
            ('λ', ansi::RED)
        };
        let baseline = (l.prompt.y + (l.prompt.h - pm.height) / 2.0 + pm.ascent).round();
        self.fonts
            .draw(canvas, glyph, l.prompt.x + 2.0 * s, baseline, pm, 1, color, 255, false);

        let radius = 6.0 * s;
        let boxed = Rect::new(l.input.x + 0.5, l.input.y + 0.5, l.input.w - 1.0, l.input.h - 1.0);
        canvas.fill_round(boxed, radius, 0xffffff, if self.focused { 11 } else { 6 });
        if self.focused {
            let k = 0.5 + 0.5 * (elapsed.as_secs_f32() * 2.0).sin();
            canvas.stroke_round_with(boxed, radius, s.max(1.0), |px, _| {
                let t = ((px - boxed.x) / boxed.w).clamp(0.0, 1.0);
                let (a0, a1) = (80.0 + 60.0 * k, 60.0 + 50.0 * (1.0 - k));
                (mix(ansi::TEAL, ansi::VIOLET, t), a0 + (a1 - a0) * t)
            });
        } else {
            canvas.stroke_round_with(boxed, radius, s.max(1.0), |_, _| (0xffffff, 18.0));
        }

        let m = self.input_metrics(term);
        let pad = (8.0 * s).round();
        let text_x = l.input.x + pad;
        let max_x = l.input.right() - pad;
        let visible = (((max_x - text_x) / m.cell) as usize).max(1);
        let baseline = (l.input.y + (l.input.h - m.height) / 2.0 + m.ascent).round();
        let color = if term.command_unknown() { INPUT_BAD } else { INPUT_OK };

        let chars = term.input.chars();
        let cursor_col: usize = chars[..term.input.cursor()].iter().map(|&c| char_cells(c)).sum();
        let total: usize = chars.iter().map(|&c| char_cells(c)).sum();
        if total < visible {
            self.input_scroll = 0;
        } else if cursor_col < self.input_scroll {
            self.input_scroll = cursor_col;
        } else if cursor_col >= self.input_scroll + visible {
            self.input_scroll = cursor_col + 1 - visible;
        }

        let outer = canvas.clip;
        canvas.clip = outer.intersect(Clip::of(Rect::new(
            text_x - 1.0,
            l.input.y,
            max_x - text_x + 2.0,
            l.input.h,
        )));
        if chars.is_empty() {
            let hint = if term.busy() { RUNNING_HINT } else { PLACEHOLDER };
            self.label(canvas, hint, text_x, baseline, m, color, 110, max_x);
        }
        let selection = term.input.selection();
        let mut col = 0usize;
        for (i, &c) in chars.iter().enumerate() {
            let cells = char_cells(c);
            if col >= self.input_scroll {
                let x = text_x + (col - self.input_scroll) as f32 * m.cell;
                let selected = selection.is_some_and(|(a, b)| i >= a && i < b);
                if selected {
                    canvas.fill_rect(
                        Rect::new(x, baseline - m.ascent, cells as f32 * m.cell, m.height),
                        ansi::TEAL,
                        255,
                    );
                }
                let fg = if selected { 0x08090c } else { color };
                self.fonts.draw(canvas, c, x, baseline, m, cells, fg, 255, false);
            }
            col += cells;
        }
        let ghost = term.ghost();
        if self.focused && !ghost.is_empty() {
            let x = text_x + total.saturating_sub(self.input_scroll) as f32 * m.cell;
            let room = ((max_x - x) / m.cell) as usize;
            let shown = if str_cells(&ghost) > room {
                let mut g: String = ghost.chars().take(room.saturating_sub(1)).collect();
                g.push('…');
                g
            } else {
                ghost
            };
            if room > 1 {
                self.label(canvas, &shown, x, baseline, m, ansi::rgb(150, 170, 185), 95, max_x);
            }
        }
        let blink = now.saturating_duration_since(self.blink_reset).as_millis() % 1060 < 530;
        if self.focused && blink && selection.is_none() {
            let x = text_x + cursor_col.saturating_sub(self.input_scroll) as f32 * m.cell;
            canvas.fill_rect(
                Rect::new(x, baseline - m.ascent, s.max(1.0).round(), m.height),
                INPUT_OK,
                255,
            );
        }
        canvas.clip = outer;
    }
}

/// Soft shadow, gradient body with two corner glows, hairline edge.
fn background(px: &mut [u32], width: usize, height: usize, l: &Layout, scale: f32) {
    const BAYER: [[f32; 4]; 4] = [
        [0.0, 8.0, 2.0, 10.0],
        [12.0, 4.0, 14.0, 6.0],
        [3.0, 11.0, 1.0, 9.0],
        [15.0, 7.0, 13.0, 5.0],
    ];
    let r = l.window;
    let radius = l.radius;
    // alpha of the stacked shadow layers at each distance from the (lowered) window
    let layers = MARGIN as usize;
    let mut shadow = vec![0.0f32; layers + 2];
    let mut keep = 1.0;
    for i in (1..=layers).rev() {
        let a = (2 + (5.0 * (1.0 - i as f32 / layers as f32)) as u32) as f32 / 255.0;
        keep *= 1.0 - a;
        shadow[i] = (1.0 - keep) * 255.0;
    }
    shadow[0] = shadow[1];
    let lowered = Rect {
        y: r.y + 2.0 * scale,
        ..r
    };
    for y in 0..height {
        let py = y as f32 + 0.5;
        let v = ((py - r.y) / r.h).clamp(0.0, 1.0);
        let base = [14.0 - 7.0 * v, 17.0 - 9.0 * v, 21.0 - 11.0 * v];
        for x in 0..width {
            let fx = x as f32 + 0.5;
            let d = round_rect_distance(fx, py, r, radius);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            let mut under = 0;
            if cover < 1.0 {
                let s = round_rect_distance(fx, py, lowered, radius) / scale;
                let s = s.clamp(0.0, layers as f32 + 1.0);
                let i = (s as usize).min(layers);
                let a = shadow[i] + (shadow[i + 1] - shadow[i]) * (s - i as f32);
                // (almost) invisible, but the margin still gets the mouse for resizing
                under = (a.round() as u32).max(1) << 24;
            }
            if cover <= 0.0 {
                px[y * width + x] = under;
                continue;
            }
            let (rx, ry) = (fx - r.x, py - r.y);
            let glow =
                |cx: f32, cy: f32, rad: f32, max: f32| (max * (1.0 - (rx - cx).hypot(ry - cy) / rad)).max(0.0) / 255.0;
            let teal = glow(r.w * 0.12, -r.h * 0.05, r.w * 0.65, 26.0);
            let violet = glow(r.w * 0.95, r.h * 1.02, r.w * 0.55, 24.0);
            let mut c = base;
            for (rgb, a) in [([0.0, 217.0, 200.0], teal), ([128.0, 96.0, 208.0], violet)] {
                for k in 0..3 {
                    c[k] += (rgb[k] - c[k]) * a;
                }
            }
            // ordered dithering keeps the dark gradient free of bands
            let dither = (BAYER[y & 3][x & 3] + 0.5) / 16.0;
            let [cr, cg, cb] = c.map(|v| (v + dither) as u32);
            let color = cr << 16 | cg << 8 | cb;
            let surface = premultiply(color, (cover * 255.0 + 0.5) as u32);
            px[y * width + x] = super::over(under, surface);
        }
    }
    if radius > 0.0 {
        let mut canvas = Canvas::new(px, width, height);
        let edge = Rect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
        canvas.stroke_round_with(edge, radius - 0.5, 1.0, |x, y| {
            let t = (((x - r.x) * r.w + (y - r.y) * r.h) / (r.w * r.w + r.h * r.h)).clamp(0.0, 1.0);
            if t < 0.5 {
                let k = t * 2.0;
                (mix(ansi::TEAL, 0xffffff, k), 90.0 - 68.0 * k)
            } else {
                let k = (t - 0.5) * 2.0;
                (mix(0xffffff, ansi::VIOLET, k), 22.0 + 68.0 * k)
            }
        });
    }
}
