//! Pixel work on the CPU: scaling, BGRA -> NV12 (BT.709, limited range) and the mouse pointer.

#[derive(Default, Clone)]
pub struct Nv12 {
    pub w: usize,
    pub h: usize,
    pub y: Vec<u8>,
    pub uv: Vec<u8>,
}

impl Nv12 {
    pub fn resize(&mut self, w: usize, h: usize) {
        if (self.w, self.h) != (w, h) {
            *self = Nv12 { w, h, y: vec![16; w * h], uv: vec![128; w * h / 2] };
        }
    }
}

/// Clockwise rotation needed to turn the captured image upright.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rotation {
    None,
    R90,
    R180,
    R270,
}

/// Area weights for shrinking `src` samples to `dst`: (first source index, weights summing to 256).
fn weights(src: usize, dst: usize) -> Vec<(usize, Vec<u32>)> {
    let r = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let (a, b) = if r >= 1.0 {
                (i as f64 * r, (i + 1) as f64 * r)
            } else {
                // Enlarging: linear interpolation between the two nearest samples.
                let c = ((i as f64 + 0.5) * r).clamp(0.5, src as f64 - 0.5);
                (c - 0.5, c + 0.5)
            };
            let first = (a.floor() as usize).min(src - 1);
            let last = ((b - 1e-9).floor() as usize).clamp(first, src - 1);
            let span = b - a;
            let mut w: Vec<u32> = (first..=last)
                .map(|s| (((b.min(s as f64 + 1.0) - a.max(s as f64)) / span) * 256.0).round().max(0.0) as u32)
                .collect();
            // Put rounding errors into the heaviest weight so flat areas stay exact.
            let sum: u32 = w.iter().sum();
            let k = (0..w.len()).max_by_key(|&k| w[k]).unwrap_or(0);
            w[k] = (w[k] + 256).saturating_sub(sum);
            (first, w)
        })
        .collect()
}

#[derive(Default)]
pub struct Scaler {
    key: (usize, usize, usize, usize),
    wx: Vec<(usize, Vec<u32>)>,
    wy: Vec<(usize, Vec<u32>)>,
    scaled: Vec<u8>,
    rotated: Vec<u8>,
}

impl Scaler {
    /// Convert a BGRA image to NV12 at `out`'s size.
    pub fn convert(&mut self, src: &[u8], stride: usize, sw: usize, sh: usize, rot: Rotation, out: &mut Nv12) {
        if rot != Rotation::None {
            let mut r = std::mem::take(&mut self.rotated);
            let (rw, rh) = rotate(src, stride, sw, sh, rot, &mut r);
            self.convert(&r, rw * 4, rw, rh, Rotation::None, out);
            self.rotated = r;
            return;
        }
        if (sw, sh) == (out.w, out.h) {
            to_nv12(src, stride, out);
            return;
        }
        let key = (sw, sh, out.w, out.h);
        if self.key != key {
            self.key = key;
            self.wx = weights(sw, out.w);
            self.wy = weights(sh, out.h);
        }
        let dw = out.w;
        self.scaled.resize(dw * out.h * 4, 0);
        let mut acc = vec![0u32; dw * 3];
        // Consecutive output rows share at most one source row; keep the last one resampled.
        let mut row = vec![0u32; dw * 3];
        let mut row_index = usize::MAX;
        for (dy, (y0, ws)) in self.wy.iter().enumerate() {
            acc.fill(0);
            for (k, &wv) in ws.iter().enumerate() {
                let sy = y0 + k;
                if sy != row_index {
                    let line = &src[sy * stride..sy * stride + sw * 4];
                    for (o, (x0, wh)) in row.chunks_exact_mut(3).zip(&self.wx) {
                        let (mut b, mut g, mut r) = (0, 0, 0);
                        for (px, &w) in line[x0 * 4..].chunks_exact(4).zip(wh) {
                            b += px[0] as u32 * w;
                            g += px[1] as u32 * w;
                            r += px[2] as u32 * w;
                        }
                        (o[0], o[1], o[2]) = (b, g, r);
                    }
                    row_index = sy;
                }
                for (a, &v) in acc.iter_mut().zip(&row) {
                    *a += v * wv;
                }
            }
            let dst = &mut self.scaled[dy * dw * 4..(dy + 1) * dw * 4];
            for (d, a) in dst.chunks_exact_mut(4).zip(acc.chunks_exact(3)) {
                d[0] = ((a[0] + 32768) >> 16) as u8;
                d[1] = ((a[1] + 32768) >> 16) as u8;
                d[2] = ((a[2] + 32768) >> 16) as u8;
            }
        }
        to_nv12(&self.scaled, dw * 4, out);
    }
}

fn rotate(src: &[u8], stride: usize, w: usize, h: usize, rot: Rotation, out: &mut Vec<u8>) -> (usize, usize) {
    let (ow, oh) = if rot == Rotation::R180 { (w, h) } else { (h, w) };
    out.resize(ow * oh * 4, 0);
    for y in 0..h {
        for x in 0..w {
            let (ox, oy) = match rot {
                Rotation::None => (x, y),
                Rotation::R90 => (h - 1 - y, x),
                Rotation::R180 => (w - 1 - x, h - 1 - y),
                Rotation::R270 => (y, w - 1 - x),
            };
            let (s, d) = (y * stride + x * 4, (oy * ow + ox) * 4);
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (ow, oh)
}

#[inline(always)]
fn luma(b: i32, g: i32, r: i32) -> u8 {
    (16 + ((11966 * r + 40254 * g + 4064 * b + 32768) >> 16)) as u8
}

#[inline(always)]
fn chroma(b: i32, g: i32, r: i32) -> (u8, u8) {
    (
        (128 + ((-6596 * r - 22189 * g + 28785 * b + 32768) >> 16)) as u8,
        (128 + ((28785 * r - 26145 * g - 2640 * b + 32768) >> 16)) as u8,
    )
}

fn to_nv12(src: &[u8], stride: usize, out: &mut Nv12) {
    let (w, h) = (out.w, out.h);
    for y in 0..h {
        let line = &src[y * stride..y * stride + w * 4];
        for (d, p) in out.y[y * w..(y + 1) * w].iter_mut().zip(line.chunks_exact(4)) {
            *d = luma(p[0] as i32, p[1] as i32, p[2] as i32);
        }
    }
    for y in 0..h / 2 {
        let a = &src[2 * y * stride..2 * y * stride + w * 4];
        let b = &src[(2 * y + 1) * stride..(2 * y + 1) * stride + w * 4];
        for ((d, p), q) in out.uv[y * w..(y + 1) * w].chunks_exact_mut(2).zip(a.chunks_exact(8)).zip(b.chunks_exact(8)) {
            let s = |i: usize| (p[i] as i32 + p[i + 4] as i32 + q[i] as i32 + q[i + 4] as i32 + 2) >> 2;
            (d[0], d[1]) = chroma(s(0), s(1), s(2));
        }
    }
}

/// How a pointer pixel changes the picture below it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ink {
    Blend { b: u8, g: u8, r: u8, a: u8 },
    /// Inverts the screen (text-beam pointers).
    Invert,
}

#[derive(Default, Clone)]
pub struct Pointer {
    pub visible: bool,
    /// Top-left corner in captured pixels.
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    pub px: Vec<Ink>,
}

pub const SHAPE_MONOCHROME: u32 = 1;
#[cfg_attr(windows, allow(dead_code))]
pub const SHAPE_COLOR: u32 = 2;
pub const SHAPE_MASKED_COLOR: u32 = 4;

impl Pointer {
    /// Decode a DXGI pointer shape. Bad data leaves an empty pointer instead of failing.
    pub fn set_shape(&mut self, kind: u32, w: usize, h: usize, pitch: usize, data: &[u8]) {
        let clear = Ink::Blend { b: 0, g: 0, r: 0, a: 0 };
        let mono = kind == SHAPE_MONOCHROME;
        // Monochrome shapes hold two masks (AND, then XOR) stacked on top of each other.
        let rows = if mono { h / 2 } else { h };
        self.px.clear();
        (self.w, self.h) = (0, 0);
        let need = if mono { w.div_ceil(8) } else { w * 4 };
        if w == 0 || rows == 0 || w > 1024 || h > 2048 || pitch < need || data.len() < pitch * h {
            return;
        }
        for y in 0..rows {
            for x in 0..w {
                self.px.push(if mono {
                    let bit = |row: usize| data[row * pitch + x / 8] & (0x80 >> (x % 8)) != 0;
                    match (bit(y), bit(y + rows)) {
                        (false, false) => Ink::Blend { b: 0, g: 0, r: 0, a: 255 },
                        (false, true) => Ink::Blend { b: 255, g: 255, r: 255, a: 255 },
                        (true, false) => clear,
                        (true, true) => Ink::Invert,
                    }
                } else {
                    let p = &data[y * pitch + x * 4..][..4];
                    if kind == SHAPE_MASKED_COLOR {
                        match (p[3], p[0] | p[1] | p[2]) {
                            (0, _) => Ink::Blend { b: p[0], g: p[1], r: p[2], a: 255 },
                            (_, 0) => clear,
                            _ => Ink::Invert,
                        }
                    } else {
                        Ink::Blend { b: p[0], g: p[1], r: p[2], a: p[3] }
                    }
                });
            }
        }
        (self.w, self.h) = (w, rows);
    }

    /// Draw onto a picture that shows a `sw` x `sh` screen.
    pub fn draw(&self, out: &mut Nv12, sw: usize, sh: usize) {
        if !self.visible || self.px.is_empty() || sw == 0 || sh == 0 {
            return;
        }
        let (fx, fy) = (sw as f32 / out.w as f32, sh as f32 / out.h as f32);
        let x0 = ((self.x as f32 / fx).floor() as i32).max(0);
        let y0 = ((self.y as f32 / fy).floor() as i32).max(0);
        let x1 = (((self.x + self.w as i32) as f32 / fx).ceil() as i32).min(out.w as i32);
        let y1 = (((self.y + self.h as i32) as f32 / fy).ceil() as i32).min(out.h as i32);
        // 2x2 samples per output pixel keep edges smooth when shrinking.
        let sample = |ox: i32, oy: i32| {
            let (mut b, mut g, mut r, mut a, mut inv) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let px = ((ox as f32 + dx) * fx).floor() as i32 - self.x;
                let py = ((oy as f32 + dy) * fy).floor() as i32 - self.y;
                if px < 0 || py < 0 || px >= self.w as i32 || py >= self.h as i32 {
                    continue;
                }
                match self.px[py as usize * self.w + px as usize] {
                    Ink::Blend { b: pb, g: pg, r: pr, a: pa } => {
                        let pa = pa as u32;
                        b += pb as u32 * pa;
                        g += pg as u32 * pa;
                        r += pr as u32 * pa;
                        a += pa;
                    }
                    Ink::Invert => inv += 1,
                }
            }
            (b, g, r, a, inv)
        };
        let mix = |old: u8, new: u8, a: u32| ((old as u32 * (1020 - a) + new as u32 * a + 510) / 1020) as u8;
        for oy in y0..y1 {
            for ox in x0..x1 {
                let (b, g, r, a, inv) = sample(ox, oy);
                let yi = oy as usize * out.w + ox as usize;
                if inv >= 2 {
                    out.y[yi] = (251 - out.y[yi].clamp(16, 235) as i32) as u8;
                }
                if a > 0 {
                    let (b, g, r) = ((b / a) as i32, (g / a) as i32, (r / a) as i32);
                    out.y[yi] = mix(out.y[yi], luma(b, g, r), a);
                    if ox % 2 == 0 && oy % 2 == 0 {
                        let ci = (oy as usize / 2) * out.w + ox as usize;
                        let (u, v) = chroma(b, g, r);
                        out.uv[ci] = mix(out.uv[ci], u, a);
                        out.uv[ci + 1] = mix(out.uv[ci + 1], v, a);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, px: [u8; 4]) -> Vec<u8> {
        px.repeat(w * h)
    }

    #[test]
    fn white_black_and_red_are_exact_at_any_scale() {
        for (dw, dh) in [(64, 48), (50, 38), (22, 16), (100, 80)] {
            let mut out = Nv12::default();
            out.resize(dw, dh);
            let mut s = Scaler::default();
            s.convert(&solid(64, 48, [255, 255, 255, 0]), 256, 64, 48, Rotation::None, &mut out);
            assert!(out.y.iter().all(|&v| v == 235), "{dw}x{dh} {:?}", out.y.iter().min());
            assert!(out.uv.iter().all(|&v| v == 128));
            s.convert(&solid(64, 48, [0, 0, 0, 0]), 256, 64, 48, Rotation::None, &mut out);
            assert!(out.y.iter().all(|&v| v == 16));
            s.convert(&solid(64, 48, [0, 0, 255, 0]), 256, 64, 48, Rotation::None, &mut out);
            assert!((62..=64).contains(&out.y[0]) && (239..=241).contains(&out.uv[1]), "{} {}", out.y[0], out.uv[1]);
        }
    }

    #[test]
    fn respects_padding_between_rows() {
        let mut img = Vec::new();
        for _ in 0..4 {
            img.extend(solid(4, 1, [255, 255, 255, 0]));
            img.extend([0u8; 16]);
        }
        let mut out = Nv12::default();
        out.resize(4, 4);
        Scaler::default().convert(&img, 32, 4, 4, Rotation::None, &mut out);
        assert!(out.y.iter().all(|&v| v == 235));
    }

    #[test]
    fn rotation_moves_the_corner() {
        // One white pixel at the top left of a 4x2 image.
        let mut img = solid(4, 2, [0, 0, 0, 0]);
        img[..3].fill(255);
        for (rot, w, h, at) in [(Rotation::R90, 2, 4, (1, 0)), (Rotation::R180, 4, 2, (3, 1)), (Rotation::R270, 2, 4, (0, 3))] {
            let mut out = Vec::new();
            assert_eq!(rotate(&img, 16, 4, 2, rot, &mut out), (w, h));
            assert_eq!(out[(at.1 * w + at.0) * 4], 255, "{rot:?}");
        }
    }

    #[test]
    fn pointer_blends_clips_and_inverts() {
        let mut out = Nv12::default();
        out.resize(16, 16);
        let mut p = Pointer { visible: true, x: -2, y: -2, ..Default::default() };
        p.set_shape(SHAPE_COLOR, 4, 4, 16, &solid(4, 4, [255, 255, 255, 255]));
        p.draw(&mut out, 16, 16);
        assert_eq!((out.y[0], out.y[1], out.y[2]), (235, 235, 16));
        // Off the far edge: must not panic.
        (p.x, p.y) = (14, 14);
        p.draw(&mut out, 16, 16);
        assert_eq!(out.y[255], 235);
        // AND=1 XOR=1 inverts.
        out.y.fill(16);
        (p.x, p.y) = (0, 0);
        p.set_shape(SHAPE_MONOCHROME, 8, 2, 1, &[0xff, 0xff]);
        p.draw(&mut out, 16, 16);
        assert_eq!(out.y[0], 235);
    }

    #[test]
    fn bad_pointer_data_is_ignored() {
        let mut p = Pointer { visible: true, ..Default::default() };
        p.set_shape(SHAPE_COLOR, 32, 32, 128, &[0; 10]);
        p.set_shape(99, 0, 0, 0, &[]);
        assert!(p.px.is_empty());
    }
}
