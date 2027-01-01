//! Box drawing, block elements and braille are drawn here instead of taken from a font:
//! the lines join without gaps and they are there whatever fonts the machine has.

/// Arm weights of a box drawing character: up, right, down, left.
/// 1 light, 2 heavy, 3 double.
fn arms(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [0, 1, 0, 1],
        '━' => [0, 2, 0, 2],
        '│' => [1, 0, 1, 0],
        '┃' => [2, 0, 2, 0],
        '┌' => [0, 1, 1, 0],
        '┐' => [0, 0, 1, 1],
        '└' => [1, 1, 0, 0],
        '┘' => [1, 0, 0, 1],
        '├' => [1, 1, 1, 0],
        '┤' => [1, 0, 1, 1],
        '┬' => [0, 1, 1, 1],
        '┴' => [1, 1, 0, 1],
        '┼' => [1, 1, 1, 1],
        '┏' => [0, 2, 2, 0],
        '┓' => [0, 0, 2, 2],
        '┗' => [2, 2, 0, 0],
        '┛' => [2, 0, 0, 2],
        '┣' => [2, 2, 2, 0],
        '┫' => [2, 0, 2, 2],
        '┳' => [0, 2, 2, 2],
        '┻' => [2, 2, 0, 2],
        '╋' => [2, 2, 2, 2],
        '═' => [0, 3, 0, 3],
        '║' => [3, 0, 3, 0],
        '╔' => [0, 3, 3, 0],
        '╗' => [0, 0, 3, 3],
        '╚' => [3, 3, 0, 0],
        '╝' => [3, 0, 0, 3],
        '╠' => [3, 3, 3, 0],
        '╣' => [3, 0, 3, 3],
        '╦' => [0, 3, 3, 3],
        '╩' => [3, 3, 0, 3],
        '╬' => [3, 3, 3, 3],
        '╴' => [0, 0, 0, 1],
        '╵' => [1, 0, 0, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 1, 0],
        _ => return None,
    })
}

pub fn is_drawn(c: char) -> bool {
    arms(c).is_some() || matches!(c, '╭'..='╰' | '▀'..='▟' | '\u{2800}'..='\u{28ff}')
}

struct Mask {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Mask {
    fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, v: u8) {
        for y in y0.max(0)..y1.min(self.h as i32) {
            for x in x0.max(0)..x1.min(self.w as i32) {
                self.px[y as usize * self.w + x as usize] = v;
            }
        }
    }
}

/// Coverage mask of `w` x `h` pixels (one text cell).
pub fn draw(c: char, w: usize, h: usize) -> Vec<u8> {
    let mut m = Mask {
        w,
        h,
        px: vec![0; w * h],
    };
    let (wi, hi) = (w as i32, h as i32);
    let t = ((w as f32 / 8.0).round() as i32).max(1);
    let (cx, cy) = (wi / 2, hi / 2);
    // start of a band of width `n` around the middle
    let lo = |mid: i32, n: i32| mid - n / 2;

    if let Some(a) = arms(c) {
        let [up, right, down, left] = a;
        if a.contains(&3) {
            // a thick shape with its inside removed gives correct double junctions
            for (width, value) in [(3 * t, 255), (t, 0)] {
                let (x0, y0) = (lo(cx, t) - (width - t) / 2, lo(cy, t) - (width - t) / 2);
                let (x1, y1) = (x0 + width, y0 + width);
                if up > 0 {
                    m.rect(x0, 0, x1, y1, value);
                }
                if down > 0 {
                    m.rect(x0, y0, x1, hi, value);
                }
                if left > 0 {
                    m.rect(0, y0, x1, y1, value);
                }
                if right > 0 {
                    m.rect(x0, y0, wi, y1, value);
                }
            }
        } else {
            let heaviest = i32::from(*a.iter().max().unwrap_or(&1)) * t;
            for (i, weight) in a.into_iter().enumerate() {
                if weight == 0 {
                    continue;
                }
                let n = i32::from(weight) * t;
                let (x0, y0) = (lo(cx, n), lo(cy, n));
                let (join_x0, join_y0) = (lo(cx, heaviest), lo(cy, heaviest));
                match i {
                    0 => m.rect(x0, 0, x0 + n, join_y0 + heaviest, 255),
                    1 => m.rect(join_x0, y0, wi, y0 + n, 255),
                    2 => m.rect(x0, join_y0, x0 + n, hi, 255),
                    _ => m.rect(0, y0, join_x0 + heaviest, y0 + n, 255),
                }
            }
        }
        return m.px;
    }

    match c {
        '╭' | '╮' | '╯' | '╰' => {
            // a quarter circle continued by straight lines
            let (mx, my) = (lo(cx, t) as f32 + t as f32 / 2.0, lo(cy, t) as f32 + t as f32 / 2.0);
            let r = mx.min(my);
            let (sx, sy) = match c {
                '╭' => (1.0, 1.0),
                '╮' => (-1.0, 1.0),
                '╯' => (-1.0, -1.0),
                _ => (1.0, -1.0),
            };
            let (ox, oy) = (mx + sx * r, my + sy * r);
            for y in 0..h {
                for x in 0..w {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let past_x = (px - ox) * sx > 0.0;
                    let past_y = (py - oy) * sy > 0.0;
                    let d = match (past_x, past_y) {
                        (false, false) => (((px - ox).powi(2) + (py - oy).powi(2)).sqrt() - r).abs(),
                        (true, false) => (py - my).abs(),
                        (false, true) => (px - mx).abs(),
                        (true, true) => continue,
                    };
                    let cover = (t as f32 / 2.0 + 0.5 - d).clamp(0.0, 1.0);
                    m.px[y * w + x] = (cover * 255.0) as u8;
                }
            }
        }
        '▀' => m.rect(0, 0, wi, hi / 2, 255),
        '▁'..='█' => {
            let eighths = c as i32 - '▀' as i32;
            m.rect(0, hi - (hi * eighths + 4) / 8, wi, hi, 255);
        }
        '▉'..='▏' => {
            let eighths = '▐' as i32 - c as i32;
            m.rect(0, 0, (wi * eighths + 4) / 8, hi, 255);
        }
        '▐' => m.rect(wi / 2, 0, wi, hi, 255),
        '░' => m.rect(0, 0, wi, hi, 60),
        '▒' => m.rect(0, 0, wi, hi, 120),
        '▓' => m.rect(0, 0, wi, hi, 185),
        '▔' => m.rect(0, 0, wi, (hi + 4) / 8, 255),
        '▕' => m.rect(wi - (wi + 4) / 8, 0, wi, hi, 255),
        '▖'..='▟' => {
            // bits: upper left 1, upper right 2, lower left 4, lower right 8
            const Q: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];
            let bits = Q[c as usize - '▖' as usize];
            let (mx, my) = (wi / 2, hi / 2);
            for (bit, x0, y0, x1, y1) in [
                (1, 0, 0, mx, my),
                (2, mx, 0, wi, my),
                (4, 0, my, mx, hi),
                (8, mx, my, wi, hi),
            ] {
                if bits & bit != 0 {
                    m.rect(x0, y0, x1, y1, 255);
                }
            }
        }
        '\u{2800}'..='\u{28ff}' => {
            let bits = c as u32 - 0x2800;
            let r = (w as f32 * 0.13).max(0.8);
            for (bit, col, row) in [
                (0, 0, 0),
                (1, 0, 1),
                (2, 0, 2),
                (3, 1, 0),
                (4, 1, 1),
                (5, 1, 2),
                (6, 0, 3),
                (7, 1, 3),
            ] {
                if bits & (1 << bit) == 0 {
                    continue;
                }
                let dx = w as f32 * (0.28 + 0.44 * col as f32);
                let dy = h as f32 * (0.2 + 0.2 * row as f32);
                for y in 0..h {
                    for x in 0..w {
                        let d = ((x as f32 + 0.5 - dx).powi(2) + (y as f32 + 0.5 - dy).powi(2)).sqrt();
                        let v = ((r + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
                        let p = &mut m.px[y * w + x];
                        *p = (*p).max(v);
                    }
                }
            }
        }
        _ => {}
    }
    m.px
}
