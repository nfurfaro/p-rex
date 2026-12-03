//! Dial renderer: draws the timer face as straight-alpha RGBA pixels.
//!
//! Pure function of its inputs (scene, size, theme, fonts). Geometry is drawn
//! analytically: every pixel measures its distance to the ring, the arc and the
//! ember, which gives exact antialiasing, soft gaussian glow and a gradient
//! that follows the angle. Text comes from a variable system font.

use crate::core::{Mode, Phase};
use ab_glyph::{Font, FontVec, PxScale, ScaleFont, VariableFont};
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb(pub f32, pub f32, pub f32);

impl Rgb {
    pub const fn hex(h: u32) -> Rgb {
        Rgb(((h >> 16) & 0xff) as f32 / 255.0, ((h >> 8) & 0xff) as f32 / 255.0, (h & 0xff) as f32 / 255.0)
    }
    pub fn lerp(self, o: Rgb, t: f32) -> Rgb {
        Rgb(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t)
    }
    pub fn luma(self) -> f32 {
        0.2126 * self.0 + 0.7152 * self.1 + 0.0722 * self.2
    }
    fn gray(self) -> Rgb {
        let l = self.luma();
        Rgb(l, l, l)
    }
    pub fn to_u8(self) -> (u8, u8, u8) {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        (c(self.0), c(self.1), c(self.2))
    }
}

/// Gradient stops for a phase: start of the dial (12 o'clock) → end.
pub fn accent(phase: Phase) -> (Rgb, Rgb) {
    match phase {
        Phase::Focus => (Rgb::hex(0xFFB86B), Rgb::hex(0xFF4D6D)), // amber → coral rose
        Phase::ShortBreak => (Rgb::hex(0x43E8B0), Rgb::hex(0x38A8FF)), // mint → sky
        Phase::LongBreak => (Rgb::hex(0xB18CFF), Rgb::hex(0xFF7AD9)), // lavender → orchid
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub fg: Rgb,
    pub bg: Rgb,
}

impl Theme {
    pub fn dark(&self) -> bool {
        self.bg.luma() < 0.5
    }
}

pub struct Fonts {
    digits: FontVec,
    label: FontVec,
}

impl Fonts {
    /// Loads SF Pro Rounded (macOS) at two weights, falling back to SF Pro.
    pub fn load() -> Result<Fonts, String> {
        const CANDIDATES: &[&str] = &[
            "/System/Library/Fonts/SFNSRounded.ttf",
            "/System/Library/Fonts/SFNS.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ];
        for path in CANDIDATES {
            if let Ok(bytes) = std::fs::read(path) {
                let mut digits = FontVec::try_from_vec(bytes.clone()).map_err(|e| format!("{path}: {e}"))?;
                let mut label = FontVec::try_from_vec(bytes).map_err(|e| format!("{path}: {e}"))?;
                digits.set_variation(b"wght", 350.0);
                label.set_variation(b"wght", 620.0);
                return Ok(Fonts { digits, label });
            }
        }
        Err(format!("no usable font found (tried {})", CANDIDATES.join(", ")))
    }
}

/// Everything the dial shows. Built by the shell from a `core::View`.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub mode: Mode,
    pub phase: Phase,
    /// Fraction of the ring to draw, 0..=1 (already eased by any intro sweep).
    pub arc: f32,
    pub clock: String,
    pub label: String,
    pub sub: String,
    pub set_done: u8,
    pub long_every: u8,
    /// Breathing phase 0..1 (used while running / paused / complete).
    pub pulse: f32,
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>, // premultiplied
}

impl Canvas {
    #[inline]
    fn over(&mut self, i: usize, c: Rgb, a: f32) {
        if a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let p = &mut self.px[i];
        let k = 1.0 - a;
        p[0] = c.0 * a + p[0] * k;
        p[1] = c.1 * a + p[1] * k;
        p[2] = c.2 * a + p[2] * k;
        p[3] = a + p[3] * k;
    }

    fn into_rgba(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in self.px {
            let a = p[3].clamp(0.0, 1.0);
            if a < 1.0 / 512.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let u = |v: f32| ((v / a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out.extend_from_slice(&[u(p[0]), u(p[1]), u(p[2]), (a * 255.0 + 0.5) as u8]);
        }
        out
    }
}

#[inline]
fn smooth_cov(d: f32) -> f32 {
    // Coverage for a signed distance in pixels (negative = inside).
    (0.5 - d).clamp(0.0, 1.0)
}

#[inline]
fn ease_sin(t: f32) -> f32 {
    0.5 - 0.5 * (t * TAU).cos()
}

/// Render the dial into a `size`×`size` straight-alpha RGBA buffer.
pub fn render(scene: &Scene, width: usize, height: usize, theme: Theme, fonts: &Fonts) -> Vec<u8> {
    let mut cv = Canvas { w: width, h: height, px: vec![[0.0; 4]; width * height] };
    let s = width.min(height) as f32;
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let r = s * 0.385; // ring radius
    let w = s * 0.034; // ring stroke
    let hw = w / 2.0;
    let dark = theme.dark();
    let (ca, cb) = accent(scene.phase);

    let active = matches!(scene.mode, Mode::Running | Mode::Complete);
    let paused = scene.mode == Mode::Paused;
    let idle = scene.mode == Mode::Idle;
    let breathe = ease_sin(scene.pulse);

    // How strongly the arc is drawn, and its glow.
    let arc_alpha = match scene.mode {
        Mode::Idle => 0.30,
        Mode::Paused => 0.55,
        _ => 1.0,
    };
    let glow_gain = match scene.mode {
        Mode::Running => (if dark { 0.42 } else { 0.26 }) * (0.82 + 0.18 * breathe),
        Mode::Complete => (if dark { 0.55 } else { 0.34 }) * (0.65 + 0.35 * breathe),
        Mode::Paused => if dark { 0.12 } else { 0.08 },
        Mode::Idle => 0.0,
    };
    let sigma = w * 1.35;
    let track = theme.fg;
    let track_a = if dark { 0.075 } else { 0.09 };

    let arc_len = scene.arc.clamp(0.0, 1.0) * TAU;
    let color_at = |theta: f32| -> Rgb {
        // Symmetric around the dial (12 o'clock = start colour, 6 = end colour),
        // so a full ring has no seam.
        let col = ca.lerp(cb, 0.5 - 0.5 * theta.cos());
        if paused { col.lerp(col.gray(), 0.45) } else { col }
    };
    // Endpoints of the arc, for round caps. θ is measured clockwise from 12.
    let pt = |theta: f32, rad: f32| (cx + rad * theta.sin(), cy - rad * theta.cos());
    let (sx, sy) = pt(0.0, r);
    let (ex, ey) = pt(arc_len, r);

    // Minute ticks just outside the ring.
    let tick_r = r + w * 1.55;
    let ticks: Vec<(f32, f32, f32, bool)> = (0..60)
        .map(|i| {
            let th = i as f32 / 60.0 * TAU;
            let (x, y) = pt(th, tick_r);
            (x, y, th, i % 5 == 0)
        })
        .collect();
    let tick_small = s * 0.0026;
    let tick_big = s * 0.0042;

    // Only the annulus around the ring needs per-pixel work.
    let reach = hw + sigma * 3.2;
    let inner = (r - reach).max(0.0);
    let outer = r + reach.max(w * 2.2);

    for y in 0..height {
        let fy = y as f32 + 0.5 - cy;
        for x in 0..width {
            let fx = x as f32 + 0.5 - cx;
            let rho = (fx * fx + fy * fy).sqrt();
            if rho < inner || rho > outer {
                continue;
            }
            let i = y * width + x;
            let mut theta = fx.atan2(-fy); // 0 at 12 o'clock, clockwise
            if theta < 0.0 {
                theta += TAU;
            }

            // Minute ticks.
            let near = ((theta / TAU * 60.0).round() as usize) % 60;
            let (tx, ty, tth, big) = ticks[near];
            let td = ((x as f32 + 0.5 - tx).powi(2) + (y as f32 + 0.5 - ty).powi(2)).sqrt();
            let trad = if big { tick_big } else { tick_small };
            let tc = smooth_cov(td - trad);
            if tc > 0.0 {
                let lit = !idle && tth <= arc_len + 1e-3 && scene.arc > 0.0;
                let (col, a) = if lit {
                    (color_at(tth), if big { 0.85 } else { 0.5 } * arc_alpha)
                } else {
                    (track, if big { 0.28 } else { 0.14 })
                };
                cv.over(i, col, tc * a);
            }

            // Track.
            let dr = (rho - r).abs();
            cv.over(i, track, smooth_cov(dr - hw) * track_a);

            if arc_len <= 0.0 {
                continue;
            }
            // Distance to the arc with round caps.
            let (d, th_col) = if theta <= arc_len {
                (dr, theta)
            } else {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let d0 = ((px - sx).powi(2) + (py - sy).powi(2)).sqrt();
                let d1 = ((px - ex).powi(2) + (py - ey).powi(2)).sqrt();
                if d0 < d1 { (d0, 0.0) } else { (d1, arc_len) }
            };
            let col = color_at(th_col);
            let edge = d - hw;
            if glow_gain > 0.0 && edge > -1.0 {
                let g = (-(edge.max(0.0) / sigma).powi(2)).exp() * glow_gain;
                cv.over(i, col, g);
            }
            cv.over(i, col, smooth_cov(edge) * arc_alpha);
        }
    }

    // Ember at the moving end of the arc.
    if active && arc_len > 0.0 && scene.mode == Mode::Running {
        let er = w * 0.30;
        let halo = w * (1.6 + 0.5 * breathe);
        let x0 = (ex - halo * 2.0).max(0.0) as usize;
        let x1 = ((ex + halo * 2.0) as usize).min(width - 1);
        let y0 = (ey - halo * 2.0).max(0.0) as usize;
        let y1 = ((ey + halo * 2.0) as usize).min(height - 1);
        let head = color_at(arc_len).lerp(Rgb(1.0, 1.0, 1.0), 0.35);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - ex).powi(2) + (y as f32 + 0.5 - ey).powi(2)).sqrt();
                let i = y * width + x;
                cv.over(i, head, (-(d / halo).powi(2)).exp() * (if dark { 0.55 } else { 0.35 }));
                cv.over(i, Rgb(1.0, 1.0, 1.0), smooth_cov(d - er) * 0.95);
            }
        }
    }

    // ── Text ──
    let fg = theme.fg;
    let digit_alpha = match scene.mode {
        Mode::Paused => 0.40 + 0.55 * breathe,
        Mode::Idle => 0.78,
        _ => 0.96,
    };
    let digits_px = s * 0.205;
    let cy_digits = cy + digits_px * 0.06;
    draw_clock(&mut cv, &fonts.digits, &scene.clock, digits_px, cx, cy_digits, fg, digit_alpha);

    let label_px = s * 0.046;
    let label_col = if paused { fg } else { cb.lerp(ca, 0.25) };
    let label_alpha = if paused { 0.55 } else { 0.95 };
    draw_text_centered(
        &mut cv,
        &fonts.label,
        &scene.label.to_uppercase(),
        label_px,
        0.22,
        cx,
        cy_digits - digits_px * 0.62,
        label_col,
        label_alpha,
    );

    // Set progress: one pip per focus session in the set.
    let n = scene.long_every.max(1) as usize;
    let pip_r = s * 0.0105;
    let gap = s * 0.036;
    let total_w = gap * (n as f32 - 1.0);
    let py = cy_digits + digits_px * 0.50;
    for k in 0..n {
        let px = cx - total_w / 2.0 + gap * k as f32;
        let filled = (k as u8) < scene.set_done;
        let (ca2, cb2) = accent(Phase::Focus);
        let col = if filled { ca2.lerp(cb2, k as f32 / n.max(2) as f32) } else { fg };
        let a = if filled { 0.95 } else { 0.16 };
        disc(&mut cv, px, py, pip_r, col, a);
    }

    if !scene.sub.is_empty() {
        draw_text_centered(
            &mut cv,
            &fonts.label,
            &scene.sub,
            s * 0.036,
            0.04,
            cx,
            py + s * 0.068,
            fg,
            0.42,
        );
    }

    cv.into_rgba()
}

fn disc(cv: &mut Canvas, cx: f32, cy: f32, r: f32, col: Rgb, a: f32) {
    let (w, h) = (cv.w, cv.h);
    let x0 = (cx - r - 2.0).max(0.0) as usize;
    let x1 = ((cx + r + 2.0) as usize).min(w - 1);
    let y0 = (cy - r - 2.0).max(0.0) as usize;
    let y1 = ((cy + r + 2.0) as usize).min(h - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            cv.over(y * w + x, col, smooth_cov(d - r) * a);
        }
    }
}

fn blit_glyph(cv: &mut Canvas, font: &FontVec, ch: char, px: f32, x: f32, baseline: f32, col: Rgb, a: f32) {
    let scaled = font.as_scaled(PxScale::from(px));
    let glyph = scaled.scaled_glyph(ch);
    let mut glyph = glyph;
    glyph.position = ab_glyph::point(x, baseline);
    if let Some(outline) = font.outline_glyph(glyph) {
        let b = outline.px_bounds();
        let (w, h) = (cv.w as i64, cv.h as i64);
        outline.draw(|gx, gy, cov| {
            let xx = b.min.x as i64 + gx as i64;
            let yy = b.min.y as i64 + gy as i64;
            if xx >= 0 && yy >= 0 && xx < w && yy < h {
                cv.over((yy * w + xx) as usize, col, cov * a);
            }
        });
    }
}

/// Draw `mm:ss` with tabular digits so the face doesn't jitter as it counts.
#[allow(clippy::too_many_arguments)]
fn draw_clock(cv: &mut Canvas, font: &FontVec, text: &str, px: f32, cx: f32, cy: f32, col: Rgb, a: f32) {
    let sf = font.as_scaled(PxScale::from(px));
    let cell = ('0'..='9').map(|d| sf.h_advance(sf.glyph_id(d))).fold(0.0, f32::max);
    let colon = sf.h_advance(sf.glyph_id(':')) * 0.92;
    let width: f32 = text.chars().map(|ch| if ch.is_ascii_digit() { cell } else { colon }).sum();
    // Optically centre on the cap height of the digits.
    let cap = font.outline_glyph(sf.scaled_glyph('0')).map(|o| o.px_bounds().height()).unwrap_or(px * 0.7);
    let baseline = cy + cap / 2.0;
    let mut x = cx - width / 2.0;
    for ch in text.chars() {
        let adv = if ch.is_ascii_digit() { cell } else { colon };
        let gw = sf.h_advance(sf.glyph_id(ch));
        // Lift the colon a touch so it sits on the digits' optical centre.
        let lift = if ch == ':' { -px * 0.04 } else { 0.0 };
        blit_glyph(cv, font, ch, px, x + (adv - gw) / 2.0, baseline + lift, col, a);
        x += adv;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_centered(
    cv: &mut Canvas,
    font: &FontVec,
    text: &str,
    px: f32,
    tracking_em: f32,
    cx: f32,
    cy: f32,
    col: Rgb,
    a: f32,
) {
    let sf = font.as_scaled(PxScale::from(px));
    let track = px * tracking_em;
    let chars: Vec<char> = text.chars().collect();
    let mut width = 0.0;
    for (k, ch) in chars.iter().enumerate() {
        width += sf.h_advance(sf.glyph_id(*ch));
        if k + 1 < chars.len() {
            width += track;
            width += sf.kern(sf.glyph_id(*ch), sf.glyph_id(chars[k + 1]));
        }
    }
    let baseline = cy + sf.ascent() * 0.36;
    let mut x = cx - width / 2.0;
    for (k, ch) in chars.iter().enumerate() {
        blit_glyph(cv, font, *ch, px, x, baseline, col, a);
        x += sf.h_advance(sf.glyph_id(*ch)) + track;
        if k + 1 < chars.len() {
            x += sf.kern(sf.glyph_id(*ch), sf.glyph_id(chars[k + 1]));
        }
    }
}
