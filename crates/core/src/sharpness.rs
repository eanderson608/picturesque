//! Sharpness from edge width: the pixels an edge takes to go from dark to
//! light. Focus blur and camera shake widen it; grain and brightness barely
//! move it.
//!
//! Widths are in pixels of the image as measured, so the image passed in must
//! be the full-resolution decode, not a preview. The constants were
//! calibrated on 20 MP RAW files from one camera (Sony RX100 VII).
//!
//! Ported from <https://github.com/eanderson608/photo-tools>. This is the
//! stored sharpness of photos and faces.

use std::f32::consts::PI;

use crate::pixels::RgbImage;

/// Long edge the whole frame is measured at.
const FRAME_EDGE: u32 = 2736;
/// Faces are shrunk so that their longer side is at most this.
const FACE_EDGE: u32 = 384;
/// Frame tiles across and down.
const TILES: (usize, usize) = (8, 6);
/// How many of the sharpest tiles decide the frame.
const BEST_TILES: usize = 5;
/// (width that scores 1, width that scores 0).
const FRAME_WIDTHS: (f32, f32) = (3.6, 9.0);
const FACE_WIDTHS: (f32, f32) = (4.0, 9.5);

/// A brightened face with more grain than this cannot be judged.
const MAX_FACE_GRAIN: f32 = 3.0;

/// What makes a pixel part of a strong edge.
#[derive(Debug, Clone, Copy)]
struct EdgeRule {
    /// Side of the window the brightness step is measured over.
    window: usize,
    min_step: f32,
    min_slope: f32,
}

const FRAME_RULE: EdgeRule = EdgeRule {
    window: 21,
    min_step: 25.0,
    min_slope: 1.5,
};
const FACE_RULE: EdgeRule = EdgeRule {
    window: 13,
    min_step: 30.0,
    min_slope: 2.0,
};

/// A single-channel image, levels 0–255.
struct Plane {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

impl Plane {
    fn of(image: &RgbImage) -> Self {
        Self {
            w: image.width() as usize,
            h: image.height() as usize,
            data: image.luma(),
        }
    }

    fn cut(&self, x: usize, y: usize, w: usize, h: usize) -> Self {
        let data = (y..y + h)
            .flat_map(|row| {
                self.data[row * self.w + x..row * self.w + x + w]
                    .iter()
                    .copied()
            })
            .collect();
        Self { w, h, data }
    }
}

/// Edge width of the sharpest parts of the frame; `None` when no tile has
/// enough edges to judge.
pub fn frame_edge_width(image: &RgbImage) -> Option<f32> {
    let plane = Plane::of(&shrink_to(image, FRAME_EDGE));
    let (nx, ny) = TILES;
    let mut widths = Vec::new();
    for ty in 0..ny {
        for tx in 0..nx {
            let (x0, x1) = (tx * plane.w / nx, (tx + 1) * plane.w / nx);
            let (y0, y1) = (ty * plane.h / ny, (ty + 1) * plane.h / ny);
            if x1 - x0 < 3 || y1 - y0 < 3 {
                continue;
            }
            let tile = plane.cut(x0, y0, x1 - x0, y1 - y0);
            // Sideways shake smears upright edges but leaves level ones
            // crisp: judge by the worse of the two directions.
            let [mut across, mut down] = edge_widths(&tile, FRAME_RULE);
            if across.len() >= 25 && down.len() >= 25 {
                widths.push(percentile(&mut across, 30.0).max(percentile(&mut down, 30.0)));
            }
        }
    }
    widths.sort_by(f32::total_cmp);
    widths.truncate(BEST_TILES);
    (!widths.is_empty()).then(|| widths.iter().sum::<f32>() / widths.len() as f32)
}

/// Edge width inside `face` (a crop of the full-resolution image); `None`
/// when it has too few edges to judge. Grain makes false narrow edges, so
/// check [`face_too_grainy`] first.
pub fn face_edge_width(face: &RgbImage) -> Option<f32> {
    let plane = face_plane(face)?;
    let [across, down] = edge_widths(&plane, FACE_RULE);
    let mut all = [across, down].concat();
    (all.len() > 30).then(|| percentile(&mut all, 20.0))
}

/// Whether `face` is so grainy, typically dim and brightened, that its
/// edges are mostly noise and its width means nothing.
pub fn face_too_grainy(face: &RgbImage) -> bool {
    face_plane(face).is_some_and(|plane| grain(&plane) > MAX_FACE_GRAIN)
}

/// The face at its measuring size, brightened if dim.
fn face_plane(face: &RgbImage) -> Option<Plane> {
    let mut plane = Plane::of(&shrink_to(face, FACE_EDGE));
    if plane.w < 3 || plane.h < 3 {
        return None;
    }
    let gain = 220.0 / percentile(&mut plane.data.clone(), 99.0).max(1.0);
    for v in &mut plane.data {
        *v = (*v * gain).min(255.0);
    }
    Some(plane)
}

/// Pixel-to-pixel noise: the typical second difference, which smooth shading
/// and straight edges leave near zero.
fn grain(plane: &Plane) -> f32 {
    let w = plane.w;
    let mut found = Vec::new();
    for y in 1..plane.h - 1 {
        for x in 1..w - 1 {
            let row = |y: usize| {
                plane.data[y * w + x - 1] - 2.0 * plane.data[y * w + x] + plane.data[y * w + x + 1]
            };
            found.push((row(y - 1) - 2.0 * row(y) + row(y + 1)).abs());
        }
    }
    percentile(&mut found, 50.0) / 4.05
}

/// Frame width as a score in `0.0..=1.0`; 0 when it could not be measured.
pub fn frame_score(width: Option<f32>) -> f32 {
    width.map_or(0.0, |w| score(w, FRAME_WIDTHS))
}

/// Face width as a score in `0.0..=1.0`; 0 when it could not be measured.
pub fn face_score(width: Option<f32>) -> f32 {
    width.map_or(0.0, |w| score(w, FACE_WIDTHS))
}

fn score(width: f32, (best, worst): (f32, f32)) -> f32 {
    ((worst - width) / (worst - best)).clamp(0.0, 1.0)
}

fn shrink_to(image: &RgbImage, edge: u32) -> RgbImage {
    let long = image.width().max(image.height());
    if long <= edge {
        return image.clone();
    }
    let side = |v: u32| {
        let scaled = (u64::from(v) * u64::from(edge) + u64::from(long) / 2) / u64::from(long);
        (scaled as u32).max(1)
    };
    image.resize_area(side(image.width()), side(image.height()))
}

/// Widths of the strong edges, split by the direction the edge faces:
/// `[across, down]`. A width is the brightness step over the steepest slope.
fn edge_widths(plane: &Plane, rule: EdgeRule) -> [Vec<f32>; 2] {
    let grey = blur(plane);
    let (w, h) = (grey.w, grey.h);
    let n = w * h;
    let (mut gx, mut gy, mut slope) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    for y in 0..h {
        for x in 0..w {
            let at = |dx: isize, dy: isize| {
                grey.data[reflect(y as isize + dy, h) * w + reflect(x as isize + dx, w)]
            };
            let i = y * w + x;
            gx[i] =
                (at(1, -1) + 2.0 * at(1, 0) + at(1, 1) - at(-1, -1) - 2.0 * at(-1, 0) - at(-1, 1))
                    / 8.0;
            gy[i] =
                (at(-1, 1) + 2.0 * at(0, 1) + at(1, 1) - at(-1, -1) - 2.0 * at(0, -1) - at(1, -1))
                    / 8.0;
            slope[i] = f32::hypot(gx[i], gy[i]);
        }
    }
    let high = window_extreme(&grey.data, w, rule.window, f32::max);
    let low = window_extreme(&grey.data, w, rule.window, f32::min);
    let ridge = window_extreme(&slope, w, if rule.window < 21 { 3 } else { 5 }, f32::max);

    let mut found: [Vec<f32>; 2] = Default::default();
    for i in 0..n {
        let step = high[i] - low[i];
        if slope[i] >= ridge[i] - 1e-6 && step > rule.min_step && slope[i] > rule.min_slope {
            let angle = (gy[i].atan2(gx[i]) + PI / 4.0).rem_euclid(PI);
            found[usize::from(angle >= PI / 2.0)].push(step / (slope[i] + 1e-6));
        }
    }
    found
}

/// Mirrors an index into `0..len` without repeating the border pixel.
fn reflect(i: isize, len: usize) -> usize {
    let last = len as isize - 1;
    let i = i.abs();
    let i = if i > last { 2 * last - i } else { i };
    i.clamp(0, last) as usize
}

/// Gaussian blur with σ = 1 (9 taps).
fn blur(plane: &Plane) -> Plane {
    let mut kernel: [f32; 9] = std::array::from_fn(|i| (-((i as f32 - 4.0).powi(2)) / 2.0).exp());
    let sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|k| *k /= sum);

    let (w, h) = (plane.w, plane.h);
    let pass = |src: &[f32], across: bool| -> Vec<f32> {
        (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                kernel
                    .iter()
                    .enumerate()
                    .map(|(t, k)| {
                        let d = t as isize - 4;
                        let j = if across {
                            y * w + reflect(x as isize + d, w)
                        } else {
                            reflect(y as isize + d, h) * w + x
                        };
                        k * src[j]
                    })
                    .sum()
            })
            .collect()
    };
    let data = pass(&pass(&plane.data, true), false);
    Plane { w, h, data }
}

/// The `pick` (maximum or minimum) of the `side`×`side` window around every
/// value, ignoring what falls outside.
fn window_extreme(data: &[f32], w: usize, side: usize, pick: fn(f32, f32) -> f32) -> Vec<f32> {
    let radius = side / 2;
    let h = data.len() / w;
    let mut rows = data.to_vec();
    for (row, out) in data.chunks(w).zip(rows.chunks_mut(w)) {
        for (x, v) in out.iter_mut().enumerate() {
            let span = &row[x.saturating_sub(radius)..(x + radius + 1).min(w)];
            *v = span.iter().copied().fold(row[x], pick);
        }
    }
    let mut out = rows.clone();
    for y in 0..h {
        for other in y.saturating_sub(radius)..(y + radius + 1).min(h) {
            for x in 0..w {
                out[y * w + x] = pick(out[y * w + x], rows[other * w + x]);
            }
        }
    }
    out
}

/// Linearly interpolated percentile; sorts `values`, which must not be empty.
fn percentile(values: &mut [f32], p: f32) -> f32 {
    values.sort_by(f32::total_cmp);
    let at = (values.len() - 1) as f32 * p / 100.0;
    let low = at as usize;
    let high = (low + 1).min(values.len() - 1);
    values[low] + (values[high] - values[low]) * (at - low as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hard-edged blocks, so there are strong edges in both directions.
    fn blocks() -> RgbImage {
        RgbImage::from_fn(640, 480, |x, y| {
            // 37 px, so edges do not sit on the 80 px tile borders.
            if (x / 37 + y / 37) % 2 == 0 {
                [40, 40, 40]
            } else {
                [200, 200, 200]
            }
        })
    }

    /// Box blur with separate horizontal and vertical radii.
    fn smear(image: &RgbImage, rx: u32, ry: u32) -> RgbImage {
        let (w, h) = (image.width(), image.height());
        RgbImage::from_fn(w, h, |x, y| {
            let (mut sum, mut n) = (0u32, 0u32);
            for yy in y.saturating_sub(ry)..(y + ry + 1).min(h) {
                for xx in x.saturating_sub(rx)..(x + rx + 1).min(w) {
                    sum += u32::from(image.pixel(xx, yy)[0]);
                    n += 1;
                }
            }
            [(sum / n) as u8; 3]
        })
    }

    #[test]
    fn scores_fall_with_blur_in_any_direction() {
        let sharp = blocks();
        let cases = [
            ("sharp", sharp.clone(), 0.9, 1.0),
            ("out of focus", smear(&sharp, 6, 6), 0.0, 0.2),
            ("sideways shake", smear(&sharp, 7, 0), 0.0, 0.2),
            ("vertical shake", smear(&sharp, 0, 7), 0.0, 0.2),
        ];
        for (name, image, low, high) in cases {
            let frame = frame_score(frame_edge_width(&image));
            assert!((low..=high).contains(&frame), "{name} frame: {frame}");
        }
        // Small enough that the face measure does not shrink it.
        let face = sharp.crop(0, 0, 384, 384);
        assert!(face_score(face_edge_width(&face)) > 0.9);
        assert!(face_score(face_edge_width(&smear(&face, 6, 6))) < 0.2);
    }

    #[test]
    fn images_without_edges_cannot_be_judged() {
        for (w, h) in [(0, 0), (1, 1), (3, 3), (200, 150)] {
            let flat = RgbImage::filled(w, h, [128, 128, 128]);
            assert_eq!(frame_edge_width(&flat), None, "{w}x{h}");
            assert_eq!(face_edge_width(&flat), None, "{w}x{h}");
        }
        assert_eq!(frame_score(None), 0.0);
    }

    #[test]
    fn percentiles_interpolate() {
        let mut v = [4.0, 1.0, 3.0, 2.0];
        assert_eq!(percentile(&mut v, 0.0), 1.0);
        assert_eq!(percentile(&mut v, 50.0), 2.5);
        assert_eq!(percentile(&mut v, 100.0), 4.0);
    }
}
