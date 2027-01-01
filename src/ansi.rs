//! Colours and an incremental ANSI / SGR parser.

/// 0xRRGGBB
pub type Color = u32;

pub const TEAL: Color = 0x00d9c8;
pub const VIOLET: Color = 0x8060d0;
pub const BG: Color = 0x0a0b0d;
pub const TEXT: Color = 0xb8c8d4;
pub const DIM: Color = 0x6f8898;
pub const MUTED: Color = 0x8fa8bc;
pub const FAINT: Color = 0x4f5a66;
pub const RED: Color = 0xe05a6a;

const PALETTE: [Color; 16] = [
    0x3a4450, 0xe05a6a, 0x5fd68a, 0xe0b050, 0x5a9fd0, 0xb08cf0, 0x00d9c8, 0xc0ccd6, 0x4f5a66, 0xff7a8a, 0x86efac,
    0xf5cc6a, 0x7ab8e8, 0xc9a8ff, 0x4ff0e0, 0xf2f7fa,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub color: Color,
    pub bold: bool,
    pub underline: bool,
}

impl Style {
    pub const fn new(color: Color) -> Self {
        Style {
            color,
            bold: false,
            underline: false,
        }
    }
}

impl Default for Style {
    fn default() -> Self {
        Style::new(TEXT)
    }
}

pub fn rgb(r: u8, g: u8, b: u8) -> Color {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let ch = |s: u32| {
        let x = ((a >> s) & 255) as f32;
        let y = ((b >> s) & 255) as f32;
        ((x + (y - x) * t).round().clamp(0.0, 255.0)) as u32
    };
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

fn color256(n: u32) -> Color {
    match n {
        0..=15 => PALETTE[n as usize],
        16..=231 => {
            let n = n - 16;
            rgb((n / 36 * 51) as u8, ((n / 6) % 6 * 51) as u8, (n % 6 * 51) as u8)
        }
        _ => {
            let v = (n.min(255) - 232) * 10 + 8;
            rgb(v as u8, v as u8, v as u8)
        }
    }
}

/// Keeps colour / bold / underline across chunks and lines, and holds back an
/// escape sequence that was cut in half at the end of a chunk.
pub struct AnsiStream {
    default: Color,
    color: Color,
    bold: bool,
    underline: bool,
    dim: bool,
    carry: String,
}

enum Seq {
    /// A complete sequence of this many bytes; `Some` holds SGR parameters.
    Done(usize, Option<(usize, usize)>),
    Incomplete,
}

fn scan(s: &[u8]) -> Seq {
    // s[0] is ESC
    let Some(&kind) = s.get(1) else { return Seq::Incomplete };
    match kind {
        b'[' => {
            let mut i = 2;
            while i < s.len() && (0x20..=0x3f).contains(&s[i]) {
                i += 1;
            }
            match s.get(i) {
                None => Seq::Incomplete,
                Some(&b'm') => {
                    let params = &s[2..i];
                    let sgr = params.iter().all(|c| c.is_ascii_digit() || *c == b';' || *c == b':');
                    Seq::Done(i + 1, sgr.then_some((2, i)))
                }
                Some(&f) if (0x40..=0x7e).contains(&f) => Seq::Done(i + 1, None),
                // not a CSI after all: drop only the introducer
                Some(_) => Seq::Done(2, None),
            }
        }
        b']' => {
            let mut i = 2;
            while i < s.len() {
                match s[i] {
                    0x07 => return Seq::Done(i + 1, None),
                    0x1b => {
                        return match s.get(i + 1) {
                            None => Seq::Incomplete,
                            Some(&b'\\') => Seq::Done(i + 2, None),
                            Some(_) => Seq::Done(i, None),
                        }
                    }
                    _ => i += 1,
                }
            }
            Seq::Incomplete
        }
        b'(' | b')' => match s.get(2) {
            None => Seq::Incomplete,
            Some(c) if c.is_ascii_alphanumeric() => Seq::Done(3, None),
            Some(_) => Seq::Done(2, None),
        },
        b'=' | b'>' => Seq::Done(2, None),
        _ => Seq::Done(1, None),
    }
}

impl AnsiStream {
    pub fn new(default: Color) -> Self {
        AnsiStream {
            default,
            color: default,
            bold: false,
            underline: false,
            dim: false,
            carry: String::new(),
        }
    }

    pub fn reset(&mut self) {
        *self = AnsiStream::new(self.default);
    }

    fn style(&self) -> Style {
        let color = if self.dim { mix(self.color, BG, 0.5) } else { self.color };
        Style {
            color,
            bold: self.bold,
            underline: self.underline,
        }
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<(String, Style)> {
        let text: String = if self.carry.is_empty() {
            chunk.to_string()
        } else {
            let mut t = std::mem::take(&mut self.carry);
            t.push_str(chunk);
            t
        };
        let bytes = text.as_bytes();
        let mut out: Vec<(String, Style)> = Vec::new();
        let mut cur = String::new();
        let mut i = 0;
        let mut plain = 0; // start of the pending plain run
        macro_rules! flush_plain {
            ($end:expr) => {
                if plain < $end {
                    cur.push_str(&text[plain..$end]);
                }
            };
        }
        while i < bytes.len() {
            let b = bytes[i];
            if b >= 0x20 && b != 0x7f {
                i += 1;
                continue;
            }
            match b {
                b'\t' | b'\n' => {
                    i += 1;
                    continue;
                }
                b'\r' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        flush_plain!(i);
                        plain = i + 1;
                    }
                    i += 1;
                    continue;
                }
                0x1b => {
                    flush_plain!(i);
                    match scan(&bytes[i..]) {
                        Seq::Incomplete => {
                            // an endless "sequence" must not swallow the output for ever
                            if bytes.len() - i <= 4096 {
                                self.carry = text[i..].to_string();
                                plain = bytes.len();
                                break;
                            }
                            i += 1;
                        }
                        Seq::Done(n, sgr) => {
                            if let Some((a, z)) = sgr {
                                if !cur.is_empty() {
                                    out.push((std::mem::take(&mut cur), self.style()));
                                }
                                self.apply(&text[i + a..i + z]);
                            }
                            i += n;
                        }
                    }
                    plain = i;
                }
                _ => {
                    flush_plain!(i);
                    i += 1;
                    plain = i;
                }
            }
        }
        flush_plain!(bytes.len());
        if !cur.is_empty() {
            out.push((cur, self.style()));
        }
        out
    }

    fn apply(&mut self, params: &str) {
        let codes: Vec<&str> = params.split([';', ':']).collect();
        let num = |s: &str| -> Option<u32> {
            if s.is_empty() {
                Some(0)
            } else {
                s.parse().ok()
            }
        };
        let mut i = 0;
        while i < codes.len() {
            let Some(c) = num(codes[i]) else {
                i += 1;
                continue;
            };
            match c {
                0 => {
                    self.color = self.default;
                    self.bold = false;
                    self.underline = false;
                    self.dim = false;
                }
                1 => self.bold = true,
                2 => self.dim = true,
                22 => {
                    self.bold = false;
                    self.dim = false;
                }
                4 => self.underline = true,
                24 => self.underline = false,
                30..=37 => self.color = PALETTE[(c - 30) as usize],
                90..=97 => self.color = PALETTE[(c - 90 + 8) as usize],
                39 => self.color = self.default,
                38 | 48 | 58 => {
                    let mode = codes.get(i + 1).copied().unwrap_or("");
                    let mut new = None;
                    if mode == "5" && i + 2 < codes.len() {
                        new = num(codes[i + 2]).map(color256);
                        i += 2;
                    } else if mode == "2" && i + 4 < codes.len() {
                        let v: Vec<u32> = codes[i + 2..i + 5].iter().filter_map(|s| num(s)).collect();
                        if v.len() == 3 {
                            new = Some(rgb(v[0].min(255) as u8, v[1].min(255) as u8, v[2].min(255) as u8));
                        }
                        i += 4;
                    }
                    // 48 (background) and 58 are skipped
                    if let (38, Some(col)) = (c, new) {
                        self.color = col;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(v: &[(String, Style)]) -> String {
        v.iter().map(|(t, _)| t.as_str()).collect()
    }

    #[test]
    fn colours_survive_chunks_and_split_sequences() {
        let mut a = AnsiStream::new(TEXT);
        let first = a.feed("a \x1b[31mred\x1b[");
        assert_eq!(plain(&first), "a red");
        assert_eq!(first[1].1.color, RED);
        let second = a.feed("1m bold\x1b[0m off");
        assert!(second[0].1.bold);
        assert_eq!(second[0].1.color, RED);
        assert_eq!(second[1].1, Style::new(TEXT));
    }

    #[test]
    fn strips_other_sequences_and_controls() {
        let mut a = AnsiStream::new(TEXT);
        let out = a.feed("\x1b]0;title\x07x\x1b[2K\x1b[?25l\x1b(By\x08\r\nz\rq");
        assert_eq!(plain(&out), "xy\nz\rq");
    }

    #[test]
    fn extended_colours() {
        let mut a = AnsiStream::new(TEXT);
        assert_eq!(a.feed("\x1b[38;5;196mx")[0].1.color, 0xff0000);
        assert_eq!(a.feed("\x1b[38;2;1;2;3my")[0].1.color, 0x010203);
        assert_eq!(a.feed("\x1b[48;5;1mz")[0].1.color, 0x010203);
    }
}
