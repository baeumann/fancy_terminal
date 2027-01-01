//! A small software renderer: premultiplied ARGB pixels, anti-aliased shapes, glyph masks.

pub mod font;
pub mod glyphs;
pub mod ripple;
pub mod ui;

use crate::ansi::Color;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn grow(&self, d: f32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
}

/// Integer pixel bounds, right and bottom exclusive.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Clip {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Clip {
    pub fn of(r: Rect) -> Clip {
        Clip {
            x0: r.x.floor() as i32,
            y0: r.y.floor() as i32,
            x1: r.right().ceil() as i32,
            y1: r.bottom().ceil() as i32,
        }
    }
    pub fn intersect(&self, o: Clip) -> Clip {
        let c = Clip {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        Clip {
            x1: c.x1.max(c.x0),
            y1: c.y1.max(c.y0),
            ..c
        }
    }
}

#[inline]
pub fn premultiply(color: Color, alpha: u32) -> u32 {
    let a = alpha.min(255);
    let ch = |v: u32| (v * a + 127) / 255;
    a << 24 | ch((color >> 16) & 255) << 16 | ch((color >> 8) & 255) << 8 | ch(color & 255)
}

/// Source-over for premultiplied pixels.
#[inline]
pub fn over(dst: u32, src: u32) -> u32 {
    let inv = 255 - (src >> 24);
    let scale = |v: u32| {
        let t = v * inv + 0x0080_0080;
        ((t + ((t >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
    };
    let rb = scale(dst & 0x00ff_00ff);
    let ag = scale((dst >> 8) & 0x00ff_00ff);
    src.wrapping_add(rb | (ag << 8))
}

/// Additive light ("plus" composition), saturating per channel.
#[inline]
pub fn add(dst: u32, src: u32) -> u32 {
    let (d, s) = (dst.to_le_bytes(), src.to_le_bytes());
    u32::from_le_bytes(std::array::from_fn(|i| d[i].saturating_add(s[i])))
}

pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub width: usize,
    pub height: usize,
    pub clip: Clip,
}

/// Signed distance to a rounded rectangle (negative inside).
#[inline]
pub fn round_rect_distance(px: f32, py: f32, r: Rect, radius: f32) -> f32 {
    let (hw, hh) = (r.w * 0.5, r.h * 0.5);
    let radius = radius.min(hw).min(hh).max(0.0);
    let qx = (px - (r.x + hw)).abs() - (hw - radius);
    let qy = (py - (r.y + hh)).abs() - (hh - radius);
    let (ax, ay) = (qx.max(0.0), qy.max(0.0));
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - radius
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], width: usize, height: usize) -> Canvas<'a> {
        assert!(px.len() >= width * height);
        Canvas {
            px,
            width,
            height,
            clip: Clip {
                x0: 0,
                y0: 0,
                x1: width as i32,
                y1: height as i32,
            },
        }
    }

    fn bounds(&self, c: Clip) -> Clip {
        self.clip.intersect(c).intersect(Clip {
            x0: 0,
            y0: 0,
            x1: self.width as i32,
            y1: self.height as i32,
        })
    }

    pub fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let start = y as usize * self.width + x0 as usize;
        &mut self.px[start..start + (x1 - x0).max(0) as usize]
    }

    pub fn blend(&mut self, x: i32, y: i32, color: Color, alpha: u32) {
        let c = self.bounds(self.clip);
        if x >= c.x0 && x < c.x1 && y >= c.y0 && y < c.y1 {
            let p = &mut self.px[y as usize * self.width + x as usize];
            *p = over(*p, premultiply(color, alpha));
        }
    }

    /// Axis-aligned rectangle on whole pixels.
    pub fn fill_rect(&mut self, r: Rect, color: Color, alpha: u32) {
        let c = self.bounds(Clip {
            x0: r.x.round() as i32,
            y0: r.y.round() as i32,
            x1: r.right().round() as i32,
            y1: r.bottom().round() as i32,
        });
        let src = premultiply(color, alpha);
        for y in c.y0..c.y1 {
            let row = self.row(y, c.x0, c.x1);
            if alpha >= 255 {
                row.fill(src);
            } else {
                row.iter_mut().for_each(|p| *p = over(*p, src));
            }
        }
    }

    /// Paint every pixel of a rounded rectangle with `paint(x, y) -> (colour, alpha)`.
    pub fn fill_round_with(&mut self, r: Rect, radius: f32, paint: impl Fn(f32, f32) -> (Color, f32)) {
        let c = self.bounds(Clip::of(r));
        for y in c.y0..c.y1 {
            let py = y as f32 + 0.5;
            for x in c.x0..c.x1 {
                let px = x as f32 + 0.5;
                let cover = (0.5 - round_rect_distance(px, py, r, radius)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let (color, a) = paint(px, py);
                    let p = &mut self.px[y as usize * self.width + x as usize];
                    *p = over(*p, premultiply(color, (a * cover + 0.5) as u32));
                }
            }
        }
    }

    pub fn fill_round(&mut self, r: Rect, radius: f32, color: Color, alpha: u32) {
        self.fill_round_with(r, radius, |_, _| (color, alpha as f32));
    }

    /// Outline of width `width` centred on the rectangle's edge.
    pub fn stroke_round_with(&mut self, r: Rect, radius: f32, width: f32, paint: impl Fn(f32, f32) -> (Color, f32)) {
        let c = self.bounds(Clip::of(r.grow(width)));
        let inner = r.grow(-(radius.max(width) + 1.0));
        for y in c.y0..c.y1 {
            let py = y as f32 + 0.5;
            let mut x = c.x0;
            while x < c.x1 {
                let px = x as f32 + 0.5;
                if py > inner.y && py < inner.bottom() && px > inner.x && px < inner.right() {
                    x = (inner.right() as i32).max(x + 1); // nothing to draw in the middle
                    continue;
                }
                let d = round_rect_distance(px, py, r, radius).abs();
                let cover = (width * 0.5 + 0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let (color, a) = paint(px, py);
                    let p = &mut self.px[y as usize * self.width + x as usize];
                    *p = over(*p, premultiply(color, (a * cover + 0.5) as u32));
                }
                x += 1;
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color, alpha: u32) {
        self.fill_round(
            Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
            radius,
            color,
            alpha,
        );
    }

    /// A line with round caps.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Color, alpha: u32) {
        let half = width * 0.5 + 1.0;
        let c = self.bounds(Clip::of(Rect::new(
            a.0.min(b.0) - half,
            a.1.min(b.1) - half,
            (a.0 - b.0).abs() + 2.0 * half,
            (a.1 - b.1).abs() + 2.0 * half,
        )));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        for y in c.y0..c.y1 {
            for x in c.x0..c.x1 {
                let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
                let d = ((px - dx * t).powi(2) + (py - dy * t).powi(2)).sqrt();
                let cover = (width * 0.5 + 0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.blend(x, y, color, (alpha as f32 * cover) as u32);
                }
            }
        }
    }

    /// An 8-bit coverage mask painted in one colour.
    #[allow(clippy::too_many_arguments)]
    pub fn mask(&mut self, x: i32, y: i32, w: usize, h: usize, data: &[u8], color: Color, alpha: u32) {
        let c = self.bounds(Clip {
            x0: x,
            y0: y,
            x1: x + w as i32,
            y1: y + h as i32,
        });
        let solid = premultiply(color, alpha);
        for yy in c.y0..c.y1 {
            let from = (yy - y) as usize * w + (c.x0 - x) as usize;
            let row = self.row(yy, c.x0, c.x1);
            for (p, &m) in row.iter_mut().zip(&data[from..]) {
                match m {
                    0 => {}
                    255 if alpha >= 255 => *p = solid,
                    _ => *p = over(*p, premultiply(color, (m as u32 * alpha + 127) / 255)),
                }
            }
        }
    }

    /// RGBA image with straight alpha (colour emoji).
    pub fn image(&mut self, x: i32, y: i32, w: usize, h: usize, rgba: &[u8]) {
        let c = self.bounds(Clip {
            x0: x,
            y0: y,
            x1: x + w as i32,
            y1: y + h as i32,
        });
        for yy in c.y0..c.y1 {
            let from = ((yy - y) as usize * w + (c.x0 - x) as usize) * 4;
            let row = self.row(yy, c.x0, c.x1);
            for (p, s) in row.iter_mut().zip(rgba[from..].chunks_exact(4)) {
                *p = over(*p, premultiply(crate::ansi::rgb(s[0], s[1], s[2]), s[3] as u32));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending() {
        assert_eq!(over(0xff000000, premultiply(0xffffff, 255)), 0xffffffff);
        assert_eq!(over(0xff000000, premultiply(0xffffff, 0)), 0xff000000);
        assert_eq!(over(0xff000000, premultiply(0xffffff, 128)), 0xff808080);
        assert_eq!(over(0, premultiply(0xff0000, 128)), 0x80800000);
        assert_eq!(add(0xff_f0_10_00, 0xff_20_10_05), 0xff_ff_20_05);
    }
}
