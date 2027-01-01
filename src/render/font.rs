//! Font loading with fallback, and a glyph cache.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::Format;
use swash::{CacheKey, FontRef};

use super::{glyphs, Canvas};
use crate::ansi::Color;

/// Always available, so the terminal can draw text on any machine.
const EMBEDDED: &[u8] = include_bytes!("../../assets/DejaVuSansMono.ttf");

struct Face {
    data: std::borrow::Cow<'static, [u8]>,
    offset: u32,
    key: CacheKey,
    /// has a variable weight axis (Cascadia)
    wght: bool,
}

impl Face {
    fn new(data: impl Into<std::borrow::Cow<'static, [u8]>>, index: usize) -> Option<Face> {
        let data = data.into();
        let font = FontRef::from_index(&data, index)?;
        let (offset, key) = (font.offset, font.key);
        let wght = font.variations().any(|v| v.tag() == swash::tag_from_bytes(b"wght"));
        Some(Face {
            offset,
            key,
            wght,
            data,
        })
    }
    fn load(path: &Path, index: usize) -> Option<Face> {
        Face::new(std::fs::read(path).ok()?, index)
    }
    fn font(&self) -> FontRef<'_> {
        FontRef {
            data: &self.data,
            offset: self.offset,
            key: self.key,
        }
    }
}

pub struct Glyph {
    pub left: i32,
    pub top: i32,
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
    pub color: bool,
}

/// Cell size of the monospace font at one pixel size.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub px: f32,
    pub cell: f32,
    pub ascent: f32,
    pub height: f32,
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct Key(char, u16, u16, bool);

pub struct Fonts {
    regular: Face,
    bold: Option<Face>,
    fallbacks: Vec<Face>,
    fallback_paths: Vec<PathBuf>,
    system: Option<fontdb::Database>,
    /// which fallback face has a character (`None`: nobody)
    found: HashMap<char, Option<usize>>,
    cache: HashMap<Key, Rc<Glyph>>,
    context: ScaleContext,
}

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        dirs.push(Path::new(&root).join("Fonts"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(Path::new(&local).join("Microsoft\\Windows\\Fonts"));
        }
    } else if cfg!(target_os = "macos") {
        dirs.extend(["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
        dirs.push(crate::sys::home_dir().join("Library/Fonts"));
        dirs.push("/System/Library/Fonts/Supplemental".into());
    } else {
        dirs.extend(
            [
                "/usr/share/fonts/truetype/cascadia-code",
                "/usr/share/fonts/truetype/jetbrains-mono",
                "/usr/share/fonts/truetype/dejavu",
                "/usr/share/fonts/TTF",
                "/usr/share/fonts/dejavu",
                "/usr/share/fonts/dejavu-sans-mono-fonts",
            ]
            .map(PathBuf::from),
        );
    }
    dirs
}

fn first_file(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .find_map(|n| dirs.iter().map(|d| d.join(n)).find(|p| p.is_file()))
}

impl Fonts {
    pub fn load() -> Fonts {
        let dirs = font_dirs();
        // (regular file, face index, bold file, bold index)
        let preferred: &[(&str, usize, &str, usize)] = &[
            ("CascadiaMono.ttf", 0, "", 0),
            ("CascadiaCode.ttf", 0, "", 0),
            ("JetBrainsMono-Regular.ttf", 0, "JetBrainsMono-Bold.ttf", 0),
            ("consola.ttf", 0, "consolab.ttf", 0),
            ("DejaVuSansMono.ttf", 0, "DejaVuSansMono-Bold.ttf", 0),
            ("Menlo.ttc", 0, "Menlo.ttc", 1),
        ];
        let mut regular = None;
        let mut bold = None;
        if let Some(path) = std::env::var_os("FANCY_FONT") {
            regular = Face::load(Path::new(&path), 0);
        }
        for &(file, index, bold_file, bold_index) in preferred {
            if regular.is_some() {
                break;
            }
            let Some(path) = first_file(&dirs, &[file]) else {
                continue;
            };
            regular = Face::load(&path, index);
            if regular.is_some() && !bold_file.is_empty() {
                bold = first_file(&dirs, &[bold_file]).and_then(|p| Face::load(&p, bold_index));
            }
        }
        let regular = regular.unwrap_or_else(|| Face::new(EMBEDDED, 0).expect("embedded font"));

        let names: &[&str] = if cfg!(windows) {
            &[
                "seguisym.ttf",
                "seguiemj.ttf",
                "msgothic.ttc",
                "msyh.ttc",
                "malgun.ttf",
                "arial.ttf",
            ]
        } else if cfg!(target_os = "macos") {
            &[
                "Apple Symbols.ttf",
                "Apple Color Emoji.ttc",
                "Hiragino Sans GB.ttc",
                "Arial Unicode.ttf",
            ]
        } else {
            &["DejaVuSans.ttf"]
        };
        let fallback_paths = names.iter().filter_map(|n| first_file(&dirs, &[n])).collect();
        Fonts {
            regular,
            bold,
            fallbacks: Vec::new(),
            fallback_paths,
            system: None,
            found: HashMap::new(),
            cache: HashMap::new(),
            context: ScaleContext::new(),
        }
    }

    /// Only the built-in font (tests, reproducible images).
    pub fn embedded() -> Fonts {
        let mut f = Fonts::load();
        f.regular = Face::new(EMBEDDED, 0).expect("embedded font");
        f.bold = None;
        f
    }

    pub fn metrics(&self, px: f32) -> Metrics {
        let font = self.regular.font();
        let m = font.metrics(&[]).scale(px);
        let gid = font.charmap().map('M');
        let advance = font.glyph_metrics(&[]).scale(px).advance_width(gid);
        Metrics {
            px,
            cell: advance.round().max(1.0),
            ascent: m.ascent.ceil(),
            height: (m.ascent.ceil() + m.descent.ceil() + m.leading).round().max(1.0),
        }
    }

    /// Index of a fallback face that has `c`, loading fonts as needed.
    fn fallback(&mut self, c: char) -> Option<usize> {
        if let Some(&known) = self.found.get(&c) {
            return known;
        }
        let has = |f: &Face| f.font().charmap().map(c) != 0;
        let mut result = self.fallbacks.iter().position(has);
        while result.is_none() && !self.fallback_paths.is_empty() {
            let path = self.fallback_paths.remove(0);
            if let Some(face) = Face::load(&path, 0) {
                self.fallbacks.push(face);
                if has(self.fallbacks.last().expect("just pushed")) {
                    result = Some(self.fallbacks.len() - 1);
                }
            }
        }
        // the embedded font, then everything that is installed
        if result.is_none() {
            if let Some(face) = Face::new(EMBEDDED, 0).filter(has) {
                self.fallbacks.push(face);
                result = Some(self.fallbacks.len() - 1);
            }
        }
        if result.is_none() && self.found.len() < 2000 {
            let db = self.system.get_or_insert_with(|| {
                let mut db = fontdb::Database::new();
                db.load_system_fonts();
                db
            });
            let id = db.faces().map(|f| f.id).find(|&id| {
                db.with_face_data(id, |data, index| {
                    FontRef::from_index(data, index as usize).is_some_and(|f| f.charmap().map(c) != 0)
                })
                .unwrap_or(false)
            });
            if let Some(face) = id.and_then(|id| {
                db.with_face_data(id, |d, i| Face::new(d.to_vec(), i as usize))
                    .flatten()
            }) {
                self.fallbacks.push(face);
                result = Some(self.fallbacks.len() - 1);
            }
        }
        self.found.insert(c, result);
        result
    }

    fn rasterize(&mut self, c: char, px: f32, bold: bool) -> Glyph {
        let empty = Glyph {
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            data: Vec::new(),
            color: false,
        };
        let primary = self.regular.font().charmap().map(c) != 0;
        let other = if primary { None } else { self.fallback(c) };
        let (face, synthetic_bold) = match other {
            Some(i) => (&self.fallbacks[i], bold),
            None => match (&self.bold, bold) {
                (Some(b), true) if b.font().charmap().map(c) != 0 => (b, false),
                _ => (&self.regular, bold && !self.regular.wght),
            },
        };
        let font = face.font();
        let gid = font.charmap().map(c);
        let builder = self.context.builder(font).size(px).hint(true);
        let mut scaler = if face.wght {
            builder
                .variations(&[("wght", if bold { 700.0 } else { 400.0 })])
                .build()
        } else {
            builder.build()
        };
        let image = Render::new(&[
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
        ])
        .format(Format::Alpha)
        .embolden(if synthetic_bold { px / 28.0 } else { 0.0 })
        .render(&mut scaler, gid);
        match image {
            Some(i) => Glyph {
                left: i.placement.left,
                top: i.placement.top,
                w: i.placement.width as usize,
                h: i.placement.height as usize,
                color: i.content == Content::Color,
                data: i.data,
            },
            None => empty,
        }
    }

    pub fn glyph(&mut self, c: char, px: f32, bold: bool) -> Rc<Glyph> {
        let key = Key(c, (px * 4.0) as u16, 0, bold);
        if let Some(g) = self.cache.get(&key) {
            return g.clone();
        }
        if self.cache.len() > 8000 {
            self.cache.clear();
        }
        let g = Rc::new(self.rasterize(c, px, bold));
        self.cache.insert(key, g.clone());
        g
    }

    /// Draw one character into the text cell that starts at (x, top). `cells` is its width.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        c: char,
        x: f32,
        baseline: f32,
        m: Metrics,
        cells: usize,
        color: Color,
        alpha: u32,
        bold: bool,
    ) {
        if c == ' ' {
            return;
        }
        if glyphs::is_drawn(c) {
            // fill the whole line cell so vertical lines connect
            let top = baseline - m.ascent;
            let (w, h) = (m.cell as usize, m.height.round() as usize);
            let line = (m.height * 1.16).round() as usize;
            let h = h.max(line);
            let key = Key(c, w as u16, h as u16, false);
            let g = match self.cache.get(&key) {
                Some(g) => g.clone(),
                None => {
                    let g = Rc::new(Glyph {
                        left: 0,
                        top: 0,
                        w,
                        h,
                        data: glyphs::draw(c, w, h),
                        color: false,
                    });
                    self.cache.insert(key, g.clone());
                    g
                }
            };
            let top = top - ((line as f32 - m.height) / 2.0).floor();
            canvas.mask(x.round() as i32, top.round() as i32, g.w, g.h, &g.data, color, alpha);
            return;
        }
        let g = self.glyph(c, m.px, bold);
        // centre glyphs from other fonts that are not as wide as the cells
        let mut dx = g.left as f32;
        if cells > 1 {
            dx += ((cells as f32 * m.cell - g.w as f32) / 2.0 - g.left as f32).max(-(g.left as f32));
        }
        let (gx, gy) = ((x + dx).round() as i32, (baseline - g.top as f32).round() as i32);
        if g.color {
            canvas.image(gx, gy, g.w, g.h, &g.data);
        } else {
            canvas.mask(gx, gy, g.w, g.h, &g.data, color, alpha);
        }
    }
}
