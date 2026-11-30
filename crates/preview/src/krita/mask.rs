//! Krita's auto tip, drawn: the mask its generators compute for a
//! [`MaskGenerator`], at the size Krita gives the dab.
//!
//! The math follows Krita 5.2's `libs/image/kis_*_mask_generator.cpp`,
//! `kis_antialiasing_fade_maker.h`, `kis_cubic_curve.cpp` and
//! `libs/brush/kis_auto_brush.cpp`, read for the format only. A generator's
//! value is Krita's: 0 paints fully and 255 not at all, and the tip stores
//! `255 - value`. The `randomness` and `density` of an auto tip are noise, so
//! the drawing leaves them out.

use super::{MaskFalloff, MaskGenerator, MaskShape};
use crate::GrayscaleBitmap;
use std::f64::consts::{PI, SQRT_2};

/// The largest side of a drawn auto tip at full size, the side limit of the
/// other tip readers.
pub(crate) const MAX_AUTO_TIP_SIDE: u32 = crate::procreate::MAX_PNG_DIMENSION;

/// The most points of a `softness_curve`. Real curves hold at most 7.
const MAX_CURVE_POINTS: usize = 1024;

/// An auto tip: its generator, its angle in radians, and the box Krita sizes
/// its dab with.
pub(crate) struct AutoTip<'a> {
    generator: &'a MaskGenerator,
    angle: f64,
    /// The mask's width and height in whole pixels, at least 1, turned by
    /// `angle`: the size of the dab at scale 1, before rounding up.
    box_width: f64,
    box_height: f64,
}

impl<'a> AutoTip<'a> {
    /// Krita truncates the mask's size to whole pixels, at least 1, and turns
    /// that box by the tip's angle. A tip of more than two spikes is as tall
    /// as it is wide.
    pub(crate) fn new(generator: &'a MaskGenerator, angle: f64) -> Self {
        let height = match generator.spikes {
            2 => generator.diameter * generator.ratio,
            _ => generator.diameter,
        };
        let (width, height) = (generator.diameter.max(1.0).trunc(), height.max(1.0).trunc());
        let (sin, cos) = angle.sin_cos();
        let (box_width, box_height) = if angle == 0.0 {
            (width, height)
        } else {
            (
                width * cos.abs() + height * sin.abs(),
                width * sin.abs() + height * cos.abs(),
            )
        };
        AutoTip {
            generator,
            angle,
            box_width,
            box_height,
        }
    }

    /// The dab's width and height in pixels at full size, saturated to `u32`.
    pub(crate) fn size(&self) -> (u32, u32) {
        (pixels(self.box_width), pixels(self.box_height))
    }

    /// The tip drawn as Krita draws its own preview of an auto tip: the mask
    /// scaled so the larger side is at most `max_cell`, never enlarged.
    /// `None` when a side at full size is over [`MAX_AUTO_TIP_SIDE`] or
    /// `max_cell` is 0.
    pub(crate) fn draw(&self, max_cell: u32) -> Option<GrayscaleBitmap> {
        let (width, height) = self.size();
        if width.max(height) > MAX_AUTO_TIP_SIDE || max_cell == 0 {
            return None;
        }
        let scale = (f64::from(max_cell) / f64::from(width.max(height))).min(1.0);
        let (box_width, box_height) = (self.box_width * scale, self.box_height * scale);
        let (width, height) = (
            pixels(box_width).min(max_cell),
            pixels(box_height).min(max_cell),
        );
        let mask = Mask::new(self.generator, scale);
        let samples = mask.supersample();
        let step = 1.0 / f64::from(samples);
        let (center_x, center_y) = (box_width / 2.0 - 0.5, box_height / 2.0 - 0.5);
        let (sin, cos) = self.angle.sin_cos();
        let mut data = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            for x in 0..width {
                let mut sum = 0u32;
                for sy in 0..samples {
                    for sx in 0..samples {
                        let dx = f64::from(x) + f64::from(sx) * step - center_x;
                        let dy = f64::from(y) + f64::from(sy) * step - center_y;
                        sum += u32::from(mask.value_at(cos * dx - sin * dy, sin * dx + cos * dy));
                    }
                }
                data.push(255 - (sum / (samples * samples)) as u8);
            }
        }
        Some(GrayscaleBitmap {
            width,
            height,
            data,
        })
    }
}

/// `size` rounded up to whole pixels, at least 1, saturated to `u32`. The
/// slack keeps a size that float math leaves a hair over a whole number at
/// that number.
fn pixels(size: f64) -> u32 {
    ((size - 1e-9).ceil() as u32).max(1)
}

/// A generator ready to sample at one scale.
struct Mask {
    kind: Kind,
    /// Krita draws nothing for a zero diameter or ratio, and nothing for a
    /// negative one here.
    empty: bool,
    antialias: bool,
    /// Half the angle between two spikes, for more than two spikes.
    spike_half_angle: Option<f64>,
    /// Width and height of the mask at this scale.
    width: f64,
    height: f64,
}

enum Kind {
    Circle {
        x_coef: f64,
        y_coef: f64,
        x_fade: f64,
        y_fade: f64,
    },
    Rectangle {
        x_coef: f64,
        y_coef: f64,
        x_fade: f64,
        y_fade: f64,
    },
    GaussCircle {
        y_coef: f64,
        gauss: GaussCurve,
        fade: Fade1D,
    },
    GaussRectangle {
        gauss: GaussBox,
        fade: Fade2D,
    },
    SoftCircle {
        x_coef: f64,
        y_coef: f64,
        curve: Curve,
        fade: Fade1D,
    },
    SoftRectangle {
        x_coef: f64,
        y_coef: f64,
        curve: Curve,
        fade: Fade2D,
    },
}

impl Mask {
    fn new(generator: &MaskGenerator, scale: f64) -> Self {
        let width = generator.diameter * scale;
        let height = generator.diameter * generator.ratio * scale;
        let (h_fade, v_fade) = (generator.horizontal_fade, generator.vertical_fade);
        // Krita's fade coefficient: the fade's share of the side, 1 for none.
        let fade_coef = |fade: f64, side: f64| match fade {
            0.0 => 1.0,
            _ => 2.0 / (fade * side),
        };
        let kind = match (&generator.falloff, generator.shape) {
            (MaskFalloff::Default, MaskShape::Circle) => Kind::Circle {
                x_coef: 2.0 / width,
                y_coef: 2.0 / height,
                x_fade: fade_coef(h_fade, width),
                y_fade: fade_coef(v_fade, height),
            },
            (MaskFalloff::Default, MaskShape::Rectangle) => Kind::Rectangle {
                x_coef: 2.0 / width,
                y_coef: 2.0 / height,
                x_fade: fade_coef(h_fade, width),
                y_fade: fade_coef(v_fade, height),
            },
            (MaskFalloff::Gaussian, MaskShape::Circle) => {
                let gauss = GaussCurve::new(h_fade, v_fade, width);
                let fade = Fade1D::new(0.5 * width, |d| gauss.value(d));
                Kind::GaussCircle {
                    y_coef: 1.0 / generator.ratio,
                    gauss,
                    fade,
                }
            }
            (MaskFalloff::Gaussian, MaskShape::Rectangle) => Kind::GaussRectangle {
                gauss: GaussBox::new(h_fade, v_fade, width, height),
                fade: Fade2D::new(0.5 * width, 0.5 * height),
            },
            (MaskFalloff::Soft { curve }, MaskShape::Circle) => {
                let curve = Curve::parse(curve.as_deref());
                let (x_coef, y_coef) = (2.0 / width, 2.0 / height);
                let fade = Fade1D::square_norm(x_coef, y_coef, |d| soft_value(curve.value(d)));
                Kind::SoftCircle {
                    x_coef,
                    y_coef,
                    curve,
                    fade,
                }
            }
            (MaskFalloff::Soft { curve }, MaskShape::Rectangle) => Kind::SoftRectangle {
                x_coef: 2.0 / width,
                y_coef: 2.0 / height,
                curve: Curve::parse(curve.as_deref()),
                fade: Fade2D::new(0.5 * width, 0.5 * height),
            },
        };
        Mask {
            kind,
            empty: !(generator.diameter > 0.0 && generator.ratio > 0.0),
            antialias: generator.antialias_edges,
            spike_half_angle: (generator.spikes > 2).then(|| PI / f64::from(generator.spikes)),
            width,
            height,
        }
    }

    /// Krita samples each pixel 3x3 times when the edges are antialiased and
    /// a side is under 10 pixels, and 6x6 times when one is under 1.
    fn supersample(&self) -> u32 {
        let small = |limit| self.width < limit || self.height < limit;
        match (self.antialias, small(1.0), small(10.0)) {
            (true, true, _) => 6,
            (true, false, true) => 3,
            _ => 1,
        }
    }

    /// Krita's value at `(x, y)` from the tip's center, in the mask's own
    /// axes: 0 paints fully, 255 not at all.
    fn value_at(&self, x: f64, y: f64) -> u8 {
        if self.empty {
            return 255;
        }
        match &self.kind {
            Kind::Circle {
                x_coef,
                y_coef,
                x_fade,
                y_fade,
            } => {
                let (mut xr, mut yr) = self.fold(x, y.abs());
                let n = norm(xr * x_coef, yr * y_coef);
                if n > 1.0 {
                    return 255;
                }
                if self.antialias {
                    xr = xr.abs() + 1.0;
                    yr = yr.abs() + 1.0;
                }
                let nf = norm(xr * x_fade, yr * y_fade);
                if nf < 1.0 {
                    return 0;
                }
                (255.0 * n * (nf - 1.0) / (nf - n)) as u8
            }
            Kind::Rectangle {
                x_coef,
                y_coef,
                x_fade,
                y_fade,
            } => {
                let (xr, yr) = self.fold(x.abs(), y.abs());
                let (mut xr, mut yr) = (xr.abs(), yr.abs());
                let (nxr, nyr) = (xr * x_coef, yr * y_coef);
                if nxr > 1.0 || nyr > 1.0 {
                    return 255;
                }
                if self.antialias {
                    xr += 1.0;
                    yr += 1.0;
                }
                let (fxr, fyr) = (xr * x_fade, yr * y_fade);
                let fx_norm = nxr * (fxr - 1.0) / (fxr - nxr);
                let fy_norm = nyr * (fyr - 1.0) / (fyr - nyr);
                let mut value = 0.0;
                if fxr > 1.0 {
                    value = fx_norm;
                }
                if fx_norm < fy_norm && fyr > 1.0 {
                    value = fy_norm;
                }
                (value * 255.0) as u8
            }
            Kind::GaussCircle {
                y_coef,
                gauss,
                fade,
            } => {
                let (xr, yr) = self.fold(x, y.abs());
                let dist = norm(xr, yr * y_coef).sqrt();
                fade.apply(dist, self.antialias)
                    .unwrap_or_else(|| gauss.value(dist))
            }
            Kind::GaussRectangle { gauss, fade } => {
                let (xr, yr) = self.fold(x, y.abs());
                fade.apply(xr, yr, self.antialias, |x, y| gauss.value(x, y))
                    .unwrap_or_else(|| gauss.value(xr, yr))
            }
            Kind::SoftCircle {
                x_coef,
                y_coef,
                curve,
                fade,
            } => {
                let (xr, yr) = self.fold(x, y.abs());
                let dist = norm(xr * x_coef, yr * y_coef);
                fade.apply(dist, self.antialias)
                    .unwrap_or_else(|| soft_value(curve.value(dist)))
            }
            Kind::SoftRectangle {
                x_coef,
                y_coef,
                curve,
                fade,
            } => {
                let (xr, yr) = self.fold(x, y.abs());
                let value = |x: f64, y: f64| {
                    let (s, t) = (x.abs() * x_coef, y.abs() * y_coef);
                    let blend = curve.value(s)
                        * (1.0 - curve.value(1.0 - s))
                        * curve.value(t)
                        * (1.0 - curve.value(1.0 - t));
                    soft_value(blend)
                };
                fade.apply(xr, yr, self.antialias, value)
                    .unwrap_or_else(|| value(xr, yr))
            }
        }
    }

    /// Krita's spikes: a point is turned back by whole spike angles until it
    /// lies within half a spike of the x axis. The turns are taken at once,
    /// so a file's spike count does not set the work per pixel.
    fn fold(&self, x: f64, y: f64) -> (f64, f64) {
        let Some(half) = self.spike_half_angle else {
            return (x, y);
        };
        let angle = y.atan2(x);
        if angle <= half {
            return (x, y);
        }
        let turns = ((angle - half) / (2.0 * half)).ceil();
        let (sin, cos) = (-turns * 2.0 * half).sin_cos();
        (cos * x - sin * y, sin * x + cos * y)
    }
}

fn norm(a: f64, b: f64) -> f64 {
    a * a + b * b
}

/// A soft generator's value for the curve's output `alpha`, 1 painting fully.
fn soft_value(alpha: f64) -> u8 {
    ((1.0 - alpha) * 255.0) as u8
}

/// Krita's Gaussian falloff along the distance from a round tip's center.
struct GaussCurve {
    center: f64,
    alpha_factor: f64,
    dist_factor: f64,
}

impl GaussCurve {
    fn new(h_fade: f64, v_fade: f64, width: f64) -> Self {
        let fade = match 1.0 - (h_fade + v_fade) / 2.0 {
            0.0 => 1e-6,
            1.0 => 1.0 - 1e-6,
            fade => fade,
        };
        let center = (2.5 * (6761.0 * fade - 10000.0)) / (SQRT_2 * 6761.0 * fade);
        GaussCurve {
            center,
            alpha_factor: 255.0 / (2.0 * erf(center)),
            dist_factor: SQRT_2 * 12500.0 / (6761.0 * fade * width / 2.0),
        }
    }

    fn value(&self, dist: f64) -> u8 {
        let dist = dist * self.dist_factor;
        let paint = (self.alpha_factor * (erf(dist + self.center) - erf(dist - self.center))) as u8;
        255 - paint
    }
}

/// Krita's Gaussian falloff of a rectangular tip, along both axes.
struct GaussBox {
    x_fade: f64,
    y_fade: f64,
    half_width: f64,
    half_height: f64,
    alpha_factor: f64,
}

impl GaussBox {
    fn new(h_fade: f64, v_fade: f64, width: f64, height: f64) -> Self {
        let x_sigma = (1.0 - h_fade / 2.0) * width * 0.1;
        let y_sigma = (1.0 - v_fade / 2.0) * height * 0.1;
        let (x_fade, y_fade) = (1.0 / (SQRT_2 * x_sigma), 1.0 / (SQRT_2 * y_sigma));
        let half_width = width * 0.5 - 2.5 * x_sigma;
        let half_height = height * 0.5 - 2.5 * y_sigma;
        let alpha_factor = 255.0 / (4.0 * erf(half_width * x_fade) * erf(half_height * y_fade));
        GaussBox {
            x_fade,
            y_fade,
            half_width,
            half_height,
            alpha_factor: if alpha_factor.is_nan() {
                0.0
            } else {
                alpha_factor
            },
        }
    }

    fn value(&self, x: f64, y: f64) -> u8 {
        let along = |half: f64, fade: f64, v: f64| erf((half + v) * fade) + erf((half - v) * fade);
        let paint = (self.alpha_factor
            * along(self.half_width, self.x_fade, x)
            * along(self.half_height, self.y_fade, y)) as u8;
        255 - paint
    }
}

/// Krita's antialiased edge of a round tip: past `radius` nothing paints,
/// and over the last stretch before it the value ramps up to 255.
struct Fade1D {
    radius: f64,
    start: f64,
    start_value: u8,
    coef: f64,
}

impl Fade1D {
    fn new(radius: f64, base: impl Fn(f64) -> u8) -> Self {
        Self::with_start(radius, (radius - 1.0).max(0.0), base)
    }

    /// The edge of a mask whose distance is the squared norm, 1 at the edge.
    fn square_norm(x_coef: f64, y_coef: f64, base: impl Fn(f64) -> u8) -> Self {
        let x = (1.0 - x_coef).max(0.0);
        let y = (1.0 - y_coef).max(0.0);
        Self::with_start(1.0, (0.5 * (x + y)).powi(2), base)
    }

    fn with_start(radius: f64, start: f64, base: impl Fn(f64) -> u8) -> Self {
        let start_value = base(start);
        Fade1D {
            radius,
            start,
            start_value,
            coef: (255.0 - f64::from(start_value)).max(0.0) / (radius - start),
        }
    }

    fn apply(&self, dist: f64, antialias: bool) -> Option<u8> {
        if dist > self.radius {
            return Some(255);
        }
        (antialias && dist > self.start)
            .then(|| (f64::from(self.start_value) + (dist - self.start) * self.coef) as u8)
    }
}

/// Krita's antialiased edge of a rectangular tip: past half the width or
/// height nothing paints, and over the last pixel before it the value ramps
/// up to 255.
struct Fade2D {
    x_limit: f64,
    y_limit: f64,
}

impl Fade2D {
    fn new(x_limit: f64, y_limit: f64) -> Self {
        Fade2D { x_limit, y_limit }
    }

    fn apply(&self, x: f64, y: f64, antialias: bool, base: impl Fn(f64, f64) -> u8) -> Option<u8> {
        let (x, y) = (x.abs(), y.abs());
        if x > self.x_limit || y > self.y_limit {
            return Some(255);
        }
        if !antialias {
            return None;
        }
        let (x_ramp, y_ramp) = (x - (self.x_limit - 1.0), y - (self.y_limit - 1.0));
        let ramp = |value: u8, by: f64| (f64::from(value) + (255.0 - f64::from(value)) * by) as u8;
        let (first, second) = match (x_ramp > 0.0, y_ramp > 0.0) {
            (true, _) => (x_ramp, (y_ramp > 0.0).then_some(y_ramp)),
            (false, true) => (y_ramp, None),
            (false, false) => return None,
        };
        let value = ramp(base(x, y), first);
        Some(match second {
            Some(by) if value < 255 => ramp(value, by),
            _ => value,
        })
    }
}

/// Krita's softness curve: a natural cubic spline through the points of a
/// `softness_curve` string, `x,y;x,y;...`, clamped to `0..=1`.
struct Curve {
    xs: Vec<f64>,
    a: Vec<f64>,
    b: Vec<f64>,
    c: Vec<f64>,
    d: Vec<f64>,
}

impl Curve {
    /// Reads a curve as Krita does: each `;`-separated pair with a comma is a
    /// point, a number that does not read is 0, and the points are sorted by
    /// `x`. An absent curve is Krita's default, `0,0;1,1`. Krita has no
    /// curve of fewer than two points, so none reads as the default and one
    /// as its constant. Over [`MAX_CURVE_POINTS`], only the first ones count.
    fn parse(text: Option<&str>) -> Self {
        let number = |s: &str| s.trim().parse::<f64>().ok().filter(|n| n.is_finite());
        let mut points: Vec<(f64, f64)> = text
            .unwrap_or("0,0;1,1")
            .split(';')
            .filter(|pair| pair.contains(','))
            .take(MAX_CURVE_POINTS)
            .map(|pair| {
                let mut parts = pair.split(',');
                let x = parts.next().and_then(number).unwrap_or(0.0);
                let y = parts.next().and_then(number).unwrap_or(0.0);
                (x, y)
            })
            .collect();
        match points.len() {
            0 => points = vec![(0.0, 0.0), (1.0, 1.0)],
            1 => points.push((points[0].0 + 1.0, points[0].1)),
            _ => {}
        }
        points.sort_by(|p, q| p.0.total_cmp(&q.0));
        Self::spline(&points)
    }

    fn spline(points: &[(f64, f64)]) -> Self {
        let n = points.len() - 1;
        let xs: Vec<f64> = points.iter().map(|p| p.0).collect();
        let a: Vec<f64> = points.iter().map(|p| p.1).collect();
        let h: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        let mut c = vec![0.0; n + 1];
        if n > 1 {
            let diag: Vec<f64> = (0..n - 1).map(|i| 2.0 * (h[i] + h[i + 1])).collect();
            let rhs: Vec<f64> = (0..n - 1)
                .map(|i| 6.0 * ((a[i + 2] - a[i + 1]) / h[i + 1] - (a[i + 1] - a[i]) / h[i]))
                .collect();
            let off = &h[1..n - 1];
            c[1..n].copy_from_slice(&solve_tridiagonal(off, &diag, &rhs));
        }
        let d: Vec<f64> = (0..n).map(|i| (c[i + 1] - c[i]) / h[i]).collect();
        let b: Vec<f64> = (0..n)
            .map(|i| -0.5 * c[i] * h[i] - d[i] * h[i] * h[i] / 6.0 + (a[i + 1] - a[i]) / h[i])
            .collect();
        Curve { xs, a, b, c, d }
    }

    fn value(&self, x: f64) -> f64 {
        let n = self.b.len();
        let x = x.max(self.xs[0]).min(self.xs[n]);
        let i = self.xs[1..n].partition_point(|&knot| knot <= x);
        let t = x - self.xs[i];
        let y = self.a[i] + self.b[i] * t + 0.5 * self.c[i] * t * t + self.d[i] * t * t * t / 6.0;
        y.clamp(0.0, 1.0)
    }
}

/// Solves a symmetric tridiagonal system: `diag` on the diagonal, `off` above
/// and below it.
fn solve_tridiagonal(off: &[f64], diag: &[f64], rhs: &[f64]) -> Vec<f64> {
    let size = diag.len();
    let mut alpha = vec![0.0; size];
    let mut beta = vec![0.0; size];
    for i in 0..size {
        let below = if i == 0 { 0.0 } else { off[i - 1] };
        let above = if i + 1 < size { off[i] } else { 0.0 };
        let denominator = diag[i] + below * if i == 0 { 0.0 } else { alpha[i - 1] };
        alpha[i] = -above / denominator;
        beta[i] = (rhs[i] - below * if i == 0 { 0.0 } else { beta[i - 1] }) / denominator;
    }
    let mut x = vec![0.0; size];
    for i in (0..size).rev() {
        x[i] = beta[i]
            + if i + 1 < size {
                alpha[i] * x[i + 1]
            } else {
                0.0
            };
    }
    x
}

/// The error function, by Abramowitz and Stegun 7.1.26, within 1.5e-7.
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let y = 1.0 - poly * (-x * x).exp();
    if x < 0.0 {
        -y
    } else {
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn generator(shape: MaskShape, falloff: MaskFalloff, diameter: f64) -> MaskGenerator {
        MaskGenerator {
            shape,
            falloff,
            diameter,
            ratio: 1.0,
            horizontal_fade: 1.0,
            vertical_fade: 1.0,
            spikes: 2,
            antialias_edges: false,
            attributes: BTreeMap::new(),
        }
    }

    fn draw(generator: &MaskGenerator, angle: f64) -> GrayscaleBitmap {
        AutoTip::new(generator, angle).draw(u32::MAX).unwrap()
    }

    fn at(bitmap: &GrayscaleBitmap, x: u32, y: u32) -> u8 {
        bitmap.data[(y * bitmap.width + x) as usize]
    }

    fn ink(bitmap: &GrayscaleBitmap) -> u64 {
        bitmap.data.iter().map(|&v| u64::from(v)).sum()
    }

    fn circle(diameter: f64) -> MaskGenerator {
        generator(MaskShape::Circle, MaskFalloff::Default, diameter)
    }

    #[test]
    fn a_hard_circle_fills_its_diameter() {
        let tip = draw(&circle(20.0), 0.0);
        assert_eq!((tip.width, tip.height), (20, 20));
        assert_eq!(at(&tip, 10, 10), 255);
        assert_eq!(at(&tip, 0, 0), 0);
        assert_eq!(at(&tip, 0, 10), 255, "the edge pixel's center is inside");
        let painted = tip.data.iter().filter(|&&v| v == 255).count() as f64;
        assert!((painted - PI * 100.0).abs() < 20.0, "{painted}");
    }

    #[test]
    fn fade_softens_the_edge_from_the_center_out() {
        let mut soft = circle(40.0);
        (soft.horizontal_fade, soft.vertical_fade) = (0.5, 0.5);
        let tip = draw(&soft, 0.0);
        assert_eq!(at(&tip, 20, 20), 255);
        let row: Vec<u8> = (20..40).map(|x| at(&tip, x, 20)).collect();
        assert!(row.windows(2).all(|w| w[0] >= w[1]), "{row:?}");
        assert!(row.iter().any(|&v| v > 0 && v < 255), "{row:?}");
        assert!(ink(&tip) < ink(&draw(&circle(40.0), 0.0)));
    }

    #[test]
    fn ratio_sets_the_height_and_more_spikes_keep_it_square() {
        let mut flat = circle(40.0);
        flat.ratio = 0.25;
        let tip = draw(&flat, 0.0);
        assert_eq!((tip.width, tip.height), (40, 10));
        flat.spikes = 4;
        let star = draw(&flat, 0.0);
        assert_eq!((star.width, star.height), (40, 40));
        // Four flat spikes along the axes, nothing on the diagonals.
        assert_eq!(at(&star, 20, 2), 255);
        assert_eq!(at(&star, 2, 20), 255);
        assert_eq!(at(&star, 8, 8), 0);
    }

    #[test]
    fn a_huge_spike_count_does_not_loop_per_spike() {
        let mut star = circle(16.0);
        star.spikes = u32::MAX;
        star.ratio = 0.5;
        let tip = draw(&star, 0.0);
        assert_eq!(at(&tip, 8, 8), 255);
    }

    #[test]
    fn angle_turns_the_tip_and_its_box() {
        let mut flat = circle(40.0);
        flat.ratio = 0.25;
        let tip = draw(&flat, PI / 2.0);
        assert_eq!((tip.width, tip.height), (10, 40));
        assert_eq!(at(&tip, 5, 1), 255);
        assert_eq!(at(&tip, 0, 1), 0);
        assert_eq!(at(&tip, 0, 20), 255);
    }

    #[test]
    fn rectangles_fill_their_box() {
        let mut rect = generator(MaskShape::Rectangle, MaskFalloff::Default, 20.0);
        rect.ratio = 0.5;
        let tip = draw(&rect, 0.0);
        assert_eq!((tip.width, tip.height), (20, 10));
        assert!(tip.data.iter().all(|&v| v == 255), "{:?}", tip.data);
    }

    #[test]
    fn gaussian_tips_are_full_at_the_center_and_fall_off() {
        for shape in [MaskShape::Circle, MaskShape::Rectangle] {
            let mut gauss = generator(shape, MaskFalloff::Gaussian, 40.0);
            (gauss.horizontal_fade, gauss.vertical_fade) = (0.5, 0.5);
            let tip = draw(&gauss, 0.0);
            assert!(at(&tip, 20, 20) >= 250, "{shape:?}: {}", at(&tip, 20, 20));
            let row: Vec<u8> = (20..40).map(|x| at(&tip, x, 20)).collect();
            assert!(row.windows(2).all(|w| w[0] >= w[1]), "{shape:?}: {row:?}");
            assert!(row[19] < 30, "{shape:?}: {row:?}");
        }
    }

    #[test]
    fn soft_tips_follow_their_curve() {
        let curve = Some("0,1;1,0;".to_string());
        let soft = generator(MaskShape::Circle, MaskFalloff::Soft { curve }, 40.0);
        let tip = draw(&soft, 0.0);
        // The curve is 1 - d over the squared distance d from the center.
        assert!(at(&tip, 20, 20) >= 254);
        let half = at(&tip, 20 + 7, 20);
        let d = ((7.5f64) / 20.0).powi(2);
        assert!((f64::from(half) - 255.0 * (1.0 - d)).abs() <= 2.0, "{half}");
        assert_eq!(at(&tip, 0, 0), 0);
        let rect = generator(
            MaskShape::Rectangle,
            MaskFalloff::Soft {
                curve: Some("0,1;1,0;".into()),
            },
            40.0,
        );
        let tip = draw(&rect, 0.0);
        // The curve 1 - t on both axes and its mirror: (1 - s)^2 (1 - t)^2.
        let expected = 255.0 * (1.0 - 0.5f64 / 20.0).powi(4);
        assert!((f64::from(at(&tip, 20, 20)) - expected).abs() <= 1.0);
        let row: Vec<u8> = (20..40).map(|x| at(&tip, x, 20)).collect();
        assert!(row.windows(2).all(|w| w[0] >= w[1]), "{row:?}");
        assert!(row[19] < 10, "{row:?}");
    }

    #[test]
    fn curves_pass_through_their_points() {
        let curve = Curve::parse(Some("0,0.4;0.43,0.12;1,0;"));
        for (x, y) in [(0.0, 0.4), (0.43, 0.12), (1.0, 0.0)] {
            assert!((curve.value(x) - y).abs() < 1e-9, "{x}");
        }
        assert!((Curve::parse(None).value(0.3) - 0.3).abs() < 1e-9);
        assert_eq!(Curve::parse(Some("junk")).value(0.5), 0.5);
        assert_eq!(Curve::parse(Some("0.2,0.7")).value(0.9), 0.7);
        // Points that share an x divide by zero, as in Krita, and must not
        // panic.
        let degenerate = Curve::parse(Some("0.5,0;0.5,1;0.5,0.2"));
        let _ = degenerate.value(0.5);
    }

    #[test]
    fn erf_matches_known_values() {
        for (x, y) in [
            (0.0, 0.0),
            (0.5, 0.520_499_9),
            (1.0, 0.842_700_8),
            (-2.0, -0.995_322_3),
        ] {
            assert!((erf(x) - y).abs() < 2e-7, "erf({x})");
        }
    }

    #[test]
    fn a_large_tip_draws_at_max_cell_and_reports_its_full_size() {
        let generator = circle(600.0);
        let tip = AutoTip::new(&generator, 0.0);
        assert_eq!(tip.size(), (600, 600));
        let drawn = tip.draw(128).unwrap();
        assert_eq!((drawn.width, drawn.height), (128, 128));
        assert_eq!(at(&drawn, 64, 64), 255);
        assert_eq!(at(&drawn, 0, 0), 0);
    }

    #[test]
    fn a_tip_over_the_side_limit_is_not_drawn() {
        let generator = circle(1e12);
        let huge = AutoTip::new(&generator, 0.0);
        assert_eq!(huge.size(), (u32::MAX, u32::MAX));
        assert!(huge.draw(8).is_none());
        let generator = circle(f64::from(MAX_AUTO_TIP_SIDE));
        let at_limit = AutoTip::new(&generator, 0.0);
        assert!(at_limit.draw(8).is_some());
    }

    #[test]
    fn an_empty_or_tiny_tip_is_one_pixel() {
        for diameter in [0.0, -5.0, 0.3] {
            let tip = draw(&circle(diameter), 0.0);
            assert_eq!((tip.width, tip.height), (1, 1), "{diameter}");
        }
        assert_eq!(draw(&circle(0.0), 0.0).data, [0]);
        let mut small = circle(3.0);
        small.antialias_edges = true;
        let tip = draw(&small, 0.0);
        assert_eq!((tip.width, tip.height), (3, 3));
        assert!(at(&tip, 1, 1) > 0);
    }
}
