//! The shock ripple: a thin bright crest with a soft glow behind it, a violet echo ring,
//! a bloom at the origin and a dot lattice that lights up as the front passes. Light adds up.
//!
//! Everything but the dots only depends on the distance from the origin, so each wave is
//! computed once per frame as a table over the distance and then looked up per pixel.

use std::time::Instant;

use super::{add, premultiply, round_rect_distance, Canvas, Clip, Rect};
use crate::ansi::{mix, rgb, Color, TEAL, VIOLET};

const SPACING: f32 = 18.0; // dot lattice pitch
const MAX_WAVES: usize = 3;
const GLOW: f32 = 0.75; // strength of the soft glow behind the crest
const CREST: Color = 0xbefff8;
const ECHO_CREST: Color = 0xaa96ff;

struct Wave {
    /// origin, relative to the area, in logical pixels
    x: f32,
    y: f32,
    color: Color,
    dot: Color,
    strength: f32,
    start: Instant,
    max_r: f32,
    duration: f32,
}

#[derive(Default)]
pub struct Ripples {
    waves: Vec<Wave>,
}

/// Radius and brightness of the wavefront `t` seconds after the start:
/// fast ease-out expansion, quick fade-in, long soft fade-out.
pub fn params(t: f32, duration: f32, max_r: f32) -> (f32, f32, f32) {
    let p = (t / duration).clamp(0.0, 1.0);
    let r = max_r * 1.06 * (1.0 - (1.0 - p).powf(2.6));
    let env = (t / 0.045).min(1.0) * (1.0 - p).powf(1.45);
    (r, env, p)
}

/// Premultiplied light over the distance from the origin, two entries per pixel.
struct Table {
    v: Vec<[f32; 4]>,
}

impl Table {
    fn put(&mut self, i: usize, color: [f32; 3], alpha: f32) {
        let e = &mut self.v[i];
        for k in 0..3 {
            e[k] += color[k] * alpha / 255.0;
        }
        e[3] += alpha;
    }

    fn ring(&mut self, scale: f32, r: f32, a: f32, body: Color, crest: Color) {
        if r < 1.0 || a < 0.01 {
            return;
        }
        let tail = 0.20 * r + 22.0;
        let lead = 5.0 + 0.01 * r;
        let outer = r + lead;
        // gradient stops: (distance, strength)
        let stops = [
            (r - tail, 0.0),
            (r - tail * 0.60, 0.04),
            (r - tail * 0.25, 0.16),
            (r - 2.0, 0.55),
            (r, 1.0),
            (outer, 0.0),
        ];
        let at = |s: f32| {
            let c = mix(body, crest, s * s);
            let alpha = 255.0 * (s * a * GLOW).min(1.0);
            ([(c >> 16 & 255) as f32, (c >> 8 & 255) as f32, (c & 255) as f32], alpha)
        };
        let points: [([f32; 3], f32); 6] = stops.map(|(_, s)| at(s));
        let crest_rgb = [
            (crest >> 16 & 255) as f32,
            (crest >> 8 & 255) as f32,
            (crest & 255) as f32,
        ];
        let crest_alpha = 255.0 * (a * 0.75).min(1.0);
        let inner = (r - tail).max(0.0);
        let first = (inner * scale * 2.0) as usize;
        let last = (((outer + 2.0) * scale * 2.0) as usize).min(self.v.len());
        for i in first..last {
            let d = (i as f32 + 0.5) / (2.0 * scale);
            if d >= inner && d <= outer {
                if let Some(k) = stops.windows(2).position(|w| d <= w[1].0) {
                    let (from, to) = (stops[k].0, stops[k + 1].0);
                    let t = if to > from {
                        ((d - from) / (to - from)).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let ((c0, a0), (c1, a1)) = (points[k], points[k + 1]);
                    let alpha = a0 + (a1 - a0) * t;
                    if alpha > 0.0 {
                        let color = [0, 1, 2].map(|j| (c0[j] * a0 * (1.0 - t) + c1[j] * a1 * t) / alpha);
                        self.put(i, color, alpha);
                    }
                }
            }
            // the thin bright crest, 1.2 logical pixels wide
            let cover = (0.6 * scale + 0.5 - (d - r).abs() * scale).clamp(0.0, 1.0);
            if cover > 0.0 {
                self.put(i, crest_rgb, crest_alpha * cover);
            }
        }
    }

    fn bloom(&mut self, scale: f32, radius: f32, color: Color, alpha: f32) {
        let c = [
            (color >> 16 & 255) as f32,
            (color >> 8 & 255) as f32,
            (color & 255) as f32,
        ];
        let last = ((radius * scale * 2.0) as usize).min(self.v.len());
        for i in 0..last {
            let d = (i as f32 + 0.5) / (2.0 * scale);
            self.put(i, c, alpha * (1.0 - d / radius).max(0.0));
        }
    }

    fn pack(&self) -> Vec<u32> {
        self.v
            .iter()
            .map(|e| {
                let [r, g, b, a] = e.map(|x| (x + 0.5).min(255.0) as u32);
                a << 24 | r << 16 | g << 8 | b
            })
            .collect()
    }
}

/// Add the table to the pixels around (cx, cy). `corner` scales light at rounded corners.
fn apply(canvas: &mut Canvas, lut: &[u32], cx: f32, cy: f32, area: Rect, radius: f32) {
    let Some(last) = lut.iter().rposition(|&v| v != 0) else {
        return;
    };
    let first = lut.iter().position(|&v| v != 0).unwrap_or(0);
    let (r_out, r_in) = ((last as f32 + 1.0) / 2.0, first as f32 / 2.0);
    let clip = canvas.clip.intersect(Clip::of(area));
    let y0 = ((cy - r_out).floor() as i32).max(clip.y0);
    let y1 = ((cy + r_out).ceil() as i32).min(clip.y1);
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        let out2 = r_out * r_out - dy * dy;
        if out2 <= 0.0 {
            continue;
        }
        let out = out2.sqrt();
        let x0 = ((cx - out).floor() as i32).max(clip.x0);
        let x1 = ((cx + out).ceil() as i32).min(clip.x1);
        // nothing is lit inside the hole of the ring
        let hole = if dy.abs() < r_in {
            (r_in * r_in - dy * dy).sqrt() - 1.0
        } else {
            0.0
        };
        let spans = if hole > 1.0 {
            [(x0, ((cx - hole) as i32).min(x1)), (((cx + hole) as i32).max(x0), x1)]
        } else {
            [(x0, x1), (0, 0)]
        };
        let near_corner_row = (y as f32) < area.y + radius || (y as f32) > area.bottom() - radius - 1.0;
        for (from, to) in spans {
            if to <= from {
                continue;
            }
            let row = canvas.row(y, from, to);
            for (i, p) in row.iter_mut().enumerate() {
                let x = (from + i as i32) as f32 + 0.5;
                let dx = x - cx;
                let index = ((dx * dx + dy * dy).sqrt() * 2.0) as usize;
                let mut light = lut.get(index).copied().unwrap_or(0);
                if light == 0 {
                    continue;
                }
                if near_corner_row && (x < area.x + radius || x > area.right() - radius) {
                    let cover = (0.5 - round_rect_distance(x, y as f32 + 0.5, area, radius)).clamp(0.0, 1.0);
                    let k = (cover * 256.0) as u32;
                    light = u32::from_le_bytes(light.to_le_bytes().map(|b| ((b as u32 * k) >> 8) as u8));
                }
                *p = add(*p, light);
            }
        }
    }
}

impl Ripples {
    /// `x`, `y` relative to the area; `w`, `h` its size — all in logical pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color, strength: f32, now: Instant) {
        let max_r = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
            .iter()
            .map(|&(a, b): &(f32, f32)| (a - x).hypot(b - y))
            .fold(0.0, f32::max);
        let duration = (0.55 + max_r / 1100.0).clamp(0.85, 1.7);
        let dot = mix(color, rgb(255, 255, 255), 0.35); // dots: lighter than the ring
        self.waves.push(Wave {
            x,
            y,
            color,
            dot,
            strength,
            start: now,
            max_r,
            duration,
        });
        let extra = self.waves.len().saturating_sub(MAX_WAVES);
        self.waves.drain(..extra);
    }

    pub fn submit(&mut self, x: f32, y: f32, w: f32, h: f32, now: Instant) {
        self.spawn(x, y, w, h, TEAL, 1.0, now);
    }

    /// Drop finished waves; true while one is still running.
    pub fn update(&mut self, now: Instant) -> bool {
        self.waves
            .retain(|w| now.saturating_duration_since(w.start).as_secs_f32() < w.duration);
        !self.waves.is_empty()
    }

    pub fn active(&self) -> bool {
        !self.waves.is_empty()
    }

    pub fn draw(&self, canvas: &mut Canvas, area: Rect, radius: f32, scale: f32, now: Instant) {
        for w in &self.waves {
            let t = now.saturating_duration_since(w.start).as_secs_f32();
            let (r, env, progress) = params(t, w.duration, w.max_r);
            let a = env * w.strength;
            if r < 1.0 || a < 0.01 {
                continue;
            }
            let reach = r + 0.01 * r + 12.0;
            let reach = if progress < 0.3 { reach.max(131.0) } else { reach };
            let mut table = Table {
                v: vec![[0.0; 4]; (reach * scale * 2.0) as usize + 4],
            };
            if progress < 0.3 {
                let k = 1.0 - progress / 0.3;
                table.bloom(scale, 40.0 + 90.0 * progress / 0.3, w.color, 110.0 * k * w.strength);
            }
            if t > 0.12 {
                // delayed violet echo
                let (r2, env2, _) = params(t - 0.12, w.duration, w.max_r);
                table.ring(scale, r2, env2 * w.strength * 0.5, VIOLET, ECHO_CREST);
            }
            table.ring(scale, r, a, w.color, CREST);
            let (cx, cy) = (area.x + w.x * scale, area.y + w.y * scale);
            apply(canvas, &table.pack(), cx, cy, area, radius);
            if r > 24.0 {
                dots(canvas, w, area, scale, r, a);
            }
        }
    }
}

/// Lattice dots in the band behind the front.
fn dots(canvas: &mut Canvas, w: &Wave, area: Rect, scale: f32, r: f32, a: f32) {
    let band = 0.14 * r + 30.0;
    let outer = r + 8.0;
    let inner = (r - band * 1.4).max(0.0);
    let (width, height) = (area.w / scale, area.h / scale);
    let row0 = ((w.y - outer) / SPACING).floor().max(0.0) as i32;
    let row1 = (((w.y + outer) / SPACING).floor() as i32).min((height / SPACING) as i32);
    for row in row0..=row1 {
        let cy = row as f32 * SPACING + SPACING / 2.0;
        let dy = cy - w.y;
        if dy.abs() > outer {
            continue;
        }
        let xo = (outer * outer - dy * dy).sqrt();
        let spans = if dy.abs() < inner {
            let xi = (inner * inner - dy * dy).sqrt();
            [(w.x - xo, w.x - xi), (w.x + xi, w.x + xo)]
        } else {
            [(w.x - xo, w.x + xo), (1.0, 0.0)]
        };
        for (lo, hi) in spans {
            if hi < lo {
                continue;
            }
            let c0 = (lo / SPACING).floor().max(0.0) as i32;
            let c1 = ((hi / SPACING).floor() as i32).min((width / SPACING) as i32);
            for col in c0..=c1 {
                let cx = col as f32 * SPACING + SPACING / 2.0;
                let d = (cx - w.x).hypot(dy);
                let u = (d - (r - 0.35 * band)) / (0.5 * band);
                let i = (-u * u).exp() * a;
                if i < 0.06 {
                    continue;
                }
                let level = ((i * 16.0) as u32).min(15);
                let color = premultiply(w.dot, 235 * level / 15);
                dot(
                    canvas,
                    area.x + cx * scale,
                    area.y + cy * scale,
                    (0.9 + 1.9 * i) * scale,
                    color,
                    area,
                );
            }
        }
    }
}

fn dot(canvas: &mut Canvas, cx: f32, cy: f32, radius: f32, color: u32, area: Rect) {
    let c = canvas.clip.intersect(Clip::of(area)).intersect(Clip::of(Rect::new(
        cx - radius - 1.0,
        cy - radius - 1.0,
        2.0 * radius + 2.0,
        2.0 * radius + 2.0,
    )));
    for y in c.y0..c.y1 {
        let row = canvas.row(y, c.x0, c.x1);
        for (i, p) in row.iter_mut().enumerate() {
            let dx = (c.x0 + i as i32) as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let cover = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            if cover > 0.0 {
                let k = (cover * 256.0) as u32;
                let light = u32::from_le_bytes(color.to_le_bytes().map(|b| ((b as u32 * k) >> 8) as u8));
                *p = add(*p, light);
            }
        }
    }
}
