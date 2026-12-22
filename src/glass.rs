//! The liquid glass itself. The backdrop is painted once per window size on the CPU and kept, so an
//! open window costs nothing between two user actions. Same lens as the website: shift = (1 - d/bezel)².

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect { Rect { x, y, w, h } }
    pub fn right(&self) -> f32 { self.x + self.w }
    pub fn bottom(&self) -> f32 { self.y + self.h }
    pub fn has(&self, x: f32, y: f32) -> bool { x >= self.x && x < self.right() && y >= self.y && y < self.bottom() }
    pub fn inset(&self, d: f32) -> Rect { Rect::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d) }
    pub fn scale(&self, k: f32) -> Rect { Rect::new(self.x * k, self.y * k, self.w * k, self.h * k) }
    pub fn mid(&self) -> f32 { self.y + self.h / 2.0 }
}

pub struct Art { pub px: Vec<[f32; 3]>, pub w: usize, pub h: usize }
impl Art {
    fn at(&self, u: f32, v: f32) -> [f32; 3] {
        let (x, y) = (u.clamp(0.0, (self.w - 2) as f32), v.clamp(0.0, (self.h - 2) as f32));
        let (i, j) = (x as usize, y as usize);
        let (fx, fy) = (x - i as f32, y - j as f32);
        let p = &self.px[j * self.w + i..];
        std::array::from_fn(|c| (p[0][c] * (1.0 - fx) + p[1][c] * fx) * (1.0 - fy) + (p[self.w][c] * (1.0 - fx) + p[self.w + 1][c] * fx) * fy)
    }
}

/// One glass surface. `body` is how much of the tint covers the art in its middle.
#[derive(Clone, Copy)]
pub struct Panel { pub r: Rect, pub radius: f32, pub body: f32 }

#[derive(Clone, Copy)]
pub struct Look { pub wash: [f32; 3], pub wash_top: f32, pub wash_low: f32, pub tint: [f32; 3], pub gain: f32, pub rim: f32, pub shadow: f32, pub alpha: f32 }

/// Signed distance to a rounded rectangle (negative inside) and the outward normal.
fn edge(r: &Rect, radius: f32, x: f32, y: f32) -> (f32, f32, f32) {
    let (px, py) = (x - r.x - r.w / 2.0, y - r.y - r.h / 2.0);
    let (qx, qy) = (px.abs() - r.w / 2.0 + radius, py.abs() - r.h / 2.0 + radius);
    let (d, nx, ny) = if qx > 0.0 && qy > 0.0 { let l = (qx * qx + qy * qy).sqrt(); (l, qx / l, qy / l) } else if qx > qy { (qx, 1.0, 0.0) } else { (qy, 0.0, 1.0) };
    (d - radius, nx * px.signum(), ny * py.signum())
}
fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) }
fn saturate(c: [f32; 3], k: f32) -> [f32; 3] { let l = c[0] * 0.114 + c[1] * 0.587 + c[2] * 0.299; std::array::from_fn(|i| (l + (c[i] - l) * k).clamp(0.0, 255.0)) }

/// Paints `area` (pixels) of a `size` window as premultiplied BGRA. `s` is pixels per layout unit.
pub fn paint(art: &Art, look: &Look, size: (usize, usize), area: Rect, s: f32, panels: &[Panel], solid: bool) -> Vec<u32> {
    let (w, h) = (area.w as usize, area.h as usize);
    let (sw, sh) = (size.0 as f32, size.1 as f32);
    let k = ((art.w as f32) / sw).min(art.h as f32 / sh); // cover the window, centred
    let (ox, oy) = ((art.w as f32 - sw * k) / 2.0, (art.h as f32 - sh * k) / 2.0);
    let mut out = vec![0u32; w * h];
    if w == 0 || h == 0 { return out; }
    let px: Vec<Panel> = panels.iter().map(|p| Panel { r: p.r.scale(s), radius: p.radius.min(p.r.h / 2.0).min(p.r.w / 2.0) * s, body: p.body }).collect();
    let reach = 18.0 * s;
    let row = |y: usize, line: &mut [u32]| {
        let fy = area.y + y as f32 + 0.5;
        let near: Vec<&Panel> = px.iter().filter(|p| fy > p.r.y - reach && fy < p.r.bottom() + reach).collect();
        let wash = look.wash_top + (look.wash_low - look.wash_top) * fy / sh;
        for (x, o) in line.iter_mut().enumerate() {
            let fx = area.x + x as f32 + 0.5;
            let mut alpha = look.alpha;
            let base = |x: f32, y: f32| std::array::from_fn(|i| art.at(ox + x * k, oy + y * k)[i] * look.gain);
            let mut c = mix(base(fx, fy), look.wash, wash);
            for p in &near {
                let (d, nx, ny) = edge(&p.r, p.radius, fx, fy);
                if d >= 0.5 {
                    // A soft shadow, lower than the glass.
                    let (sd, ..) = edge(&p.r, p.radius, fx, fy - 4.0 * s);
                    let q = (1.0 - sd.max(0.0) / (14.0 * s)).max(0.0);
                    let t = look.shadow * q * q;
                    c = mix(c, [70.0, 36.0, 14.0], t);
                    alpha += (1.0 - alpha) * t;
                    continue;
                }
                let cover = (0.5 - d).clamp(0.0, 1.0);
                let bezel = (p.r.h.min(p.r.w) / 2.0).min(26.0 * s);
                let t = (1.0 + d / bezel).clamp(0.0, 1.0); // 1 at the rim, 0 past the bezel
                let push = t * t * bezel * 0.9;
                let inside = saturate(base(fx - nx * push * 2.0, fy - ny * push * 2.0), 1.45);
                let mut g = mix(inside, look.tint, p.body - t * t * 0.32 * p.body);
                // Light from the upper left: a bright line there, a weaker one on the opposite rim.
                let lit = nx * -0.5 + ny * -0.86;
                let line = (1.0 - (d + 0.9 * s).abs() / (0.9 * s)).max(0.0);
                let glow = (1.0 + d / (7.0 * s)).max(0.0);
                g = mix(g, [255.0; 3], look.rim * (line * (0.35 + 0.65 * lit.abs()) + glow * glow * 0.35 * lit.max(0.0)).min(1.0));
                g = mix(g, [96.0, 48.0, 16.0], look.shadow * 0.55 * glow * glow * (-lit).max(0.0));
                c = mix(c, g, cover);
                alpha += (1.0 - alpha) * cover * p.body;
            }
            let a = if solid { 1.0 } else { alpha };
            // Half a level of fixed noise hides banding in the slow gradients.
            let n = ((x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D) >> 24;
            let b = |v: f32| ((v * a + n as f32 / 256.0) as u32).min((a * 255.0 + 0.5) as u32);
            *o = ((a * 255.0 + 0.5) as u32) << 24 | b(c[2]) << 16 | b(c[1]) << 8 | b(c[0]);
        }
    };
    // Resizing repaints this on every step, so it is shared between a few threads.
    let part = h.div_ceil(6).max(16);
    std::thread::scope(|t| for (i, block) in out.chunks_mut(part * w).enumerate() {
        let row = &row;
        t.spawn(move || for (j, line) in block.chunks_mut(w).enumerate() { row(i * part + j, line); });
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colours_stay_premultiplied() {
        let art = Art { px: vec![[255.0, 120.0, 0.0]; 64], w: 8, h: 8 };
        let look = Look { wash: [250.0; 3], wash_top: 0.3, wash_low: 0.6, tint: [255.0; 3], gain: 1.0, rim: 0.9, shadow: 0.2, alpha: 0.8 };
        let p = [Panel { r: Rect::new(4.0, 4.0, 40.0, 20.0), radius: 10.0, body: 0.7 }];
        for v in paint(&art, &look, (60, 40), Rect::new(0.0, 0.0, 60.0, 40.0), 1.0, &p, false) {
            let a = v >> 24;
            assert!(a >= 200 && [16, 8, 0].iter().all(|s| (v >> s & 255) <= a));
        }
        assert_eq!(edge(&Rect::new(0.0, 0.0, 10.0, 10.0), 2.0, 5.0, 0.0).0, 0.0);
    }
}
