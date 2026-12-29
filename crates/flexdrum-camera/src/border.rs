//! Find unexposed film in a camera negative with unknown holder and film dimensions.
//! Work in sensor orientation. The picture area is for the fit only.
use std::{array, ops::Range};

use flexdrum_imaging::{
    density::{FULL_SCALE, from_transmittance},
    helpers::{median, percentile},
    image::Image,
};

type Rgb = [f32; 3];

pub(super) struct Border {
    pub base: Rgb,
    pub area: (usize, usize, usize, usize),
}

fn middle(values: &[Rgb]) -> Rgb {
    array::from_fn(|i| median(&mut values.iter().map(|v| v[i]).collect::<Vec<_>>()).unwrap())
}

fn mean_base(a: Rgb, b: Rgb) -> Rgb {
    // A geometric mean in transmission gives the arithmetic mean in density.
    array::from_fn(|i| (a[i] * b[i]).sqrt())
}

fn spread([a, b, c]: Rgb) -> f32 {
    a.max(b).max(c) - a.min(b).min(c)
}

fn agree(a: Rgb, b: Rgb, limit: f32, cast: f32) -> bool {
    let d = array::from_fn(|i| from_transmittance(a[i] / b[i]));
    d.iter().all(|v| v.abs() <= limit) && spread(d) <= cast
}

struct Band {
    span: Range<usize>,
    base: Rgb,
}

struct Axis<'a> {
    image: &'a Image,
    clipped: &'a [u8],
    across: usize,
    along: usize,
    width: usize,
    mid: Range<usize>,
}

impl Axis<'_> {
    fn pixel(&self, x: usize, y: usize) -> Rgb {
        let i = (x * self.across + y * self.along) * 3;
        array::from_fn(|c| f32::from(self.image.data[i + c]) / f32::from(FULL_SCALE))
    }

    // Project the central 40% along each edge. Average along the band only, to
    // suppress grain without mixing the holder or picture into the film base.
    fn profile(&self) -> (Vec<Rgb>, Vec<bool>, Rgb) {
        let w = self.width;
        let mut centers = Vec::with_capacity(w);
        let mut even = Vec::with_capacity(w);
        let mut picture = Vec::new();
        let mut samples = Vec::new();
        for x in 0..w {
            samples.clear();
            for y in self.mid.clone().step_by(4) {
                let mut sum = [0.; 3];
                for row in y - 3..=y + 3 {
                    let p = self.pixel(x, row.clamp(self.mid.start, self.mid.end - 1));
                    for i in 0..3 {
                        sum[i] += p[i];
                    }
                }
                samples.push(sum.map(|v| v / 7.));
            }
            if (38 * w / 100..62 * w / 100).contains(&x) {
                picture.extend_from_slice(&samples);
            }
            let center = middle(&samples);
            centers.push(center);
            even.push((0..3).all(|i| {
                let mut channel: Vec<_> = samples.iter().map(|v| v[i]).collect();
                let lo = percentile(&mut channel, 0.10).unwrap();
                let hi = percentile(&mut channel, 0.90).unwrap();
                lo > 0.01 && center[i] < 0.975 && hi < 1.19 * lo
            }));
        }
        let bright: Rgb = array::from_fn(|i| {
            let mut values: Vec<_> = picture.iter().map(|v| v[i]).collect();
            percentile(&mut values, 0.98).unwrap()
        });
        for (valid, center) in even.iter_mut().zip(&centers) {
            *valid &= (0..3).all(|i| center[i] > 0.735 * bright[i]);
        }
        (centers, even, middle(&picture))
    }

    // Check each end and the middle separately. A slow gradient can pass the
    // per-column test but still give different film bases along the same edge.
    fn measured(&self, span: &Range<usize>) -> Option<Rgb> {
        if span.len() < 5 {
            return None;
        }
        let mut thirds = [[0.; 3]; 3];
        for (i, third) in thirds.iter_mut().enumerate() {
            let start = self.mid.start + i * self.mid.len() / 3;
            let end = self.mid.start + (i + 1) * self.mid.len() / 3;
            let mut samples = Vec::new();
            for x in span.clone() {
                for y in start..end {
                    if self.clipped[x * self.across + y * self.along] != 0 {
                        return None;
                    }
                    samples.push(self.pixel(x, y));
                }
            }
            *third = middle(&samples);
        }
        if (0..3).any(|c| spread(thirds.map(|p| from_transmittance(p[c]))) > 0.05) {
            return None;
        }
        Some(middle(&thirds))
    }

    fn pair(&self) -> Result<Option<Band>, ()> {
        let (centers, even, picture) = self.profile();
        let w = self.width;
        let step = ((w as f32 * 0.023).round() as usize).max(8);
        let bands = |side: Range<usize>, first: bool| {
            let mut found = Vec::new();
            let mut x = side.start;
            while x < side.end {
                if !even[x] {
                    x += 1;
                    continue;
                }
                let start = x;
                // A flat part of the scene can pass the uniformity test too.
                // Keep a large step in all three channels as a band boundary.
                x += 1;
                while x < side.end && even[x] {
                    let a = centers[x - 1];
                    let b = centers[x];
                    if (0..3).all(|i| a[i] > 1.5 * b[i]) || (0..3).all(|i| b[i] > 1.5 * a[i]) {
                        break;
                    }
                    x += 1;
                }
                if x - start < 3 {
                    continue;
                }
                let base = middle(&centers[start..x]);
                // Clear film must be brighter than the picture and there must
                // be a distinct step down at the inner edge of each band.
                let ratio: f32 = (0..3).map(|i| base[i] / picture[i].max(0.001)).product();
                let inner = if first {
                    x + 1..x + step
                } else {
                    start - step..start - 1
                };
                if ratio >= 1.22_f32.powi(3)
                    && middle(&centers[inner])
                        .iter()
                        .zip(base)
                        .any(|(v, b)| *v <= 0.91 * b)
                {
                    found.push(Band {
                        span: start..x,
                        base,
                    });
                }
            }
            found
        };
        let left = bands(0..42 * w / 100, true);
        let right = bands(58 * w / 100..w, false);
        let mut best = None;
        let mut score = 0.;
        for a in &left {
            for b in &right {
                let span = a.span.end..b.span.start;
                if span.len() * 100 < 68 * w || !agree(a.base, b.base, 0.09, 0.04) {
                    continue;
                }
                let base = mean_base(a.base, b.base);
                let width = a.span.len().min(b.span.len());
                let rank = base.iter().product::<f32>() * (width as f32).powf(0.05);
                if rank > score {
                    best = Some((a, b, Band { span, base }));
                    score = rank;
                }
            }
        }
        let Some((a, b, pair)) = best else {
            return Ok(None);
        };
        let l = self.measured(&a.span).ok_or(())?;
        let r = self.measured(&b.span).ok_or(())?;
        if !agree(l, r, 0.06, 0.03) || !agree(mean_base(l, r), pair.base, 0.036, 0.072) {
            return Err(());
        }
        Ok(Some(pair))
    }
}

fn fit_span(bands: Option<&Band>, n: usize, margin: f32) -> Range<usize> {
    let (start, end) = match bands {
        Some(pair) => (pair.span.start as f32, pair.span.end as f32),
        None => (margin * n as f32, (1. - margin) * n as f32),
    };
    let inset = ((end - start) * 0.035).round();
    (start + inset) as usize..(end - inset) as usize
}

/// One mask entry per preview pixel. A clipped source sample can disappear in
/// the downscale, so a clear-looking average alone is not enough.
pub(super) fn detect(image: &Image, clipped: &[u8]) -> Option<Border> {
    let (w, h) = (image.width, image.height);
    let pixels = w.checked_mul(h)?;
    if w.min(h) < 64 || pixels != clipped.len() || pixels.checked_mul(3)? != image.data.len() {
        return None;
    }
    let axis = |width, height, across, along| Axis {
        image,
        clipped,
        across,
        along,
        width,
        mid: 3 * height / 10..7 * height / 10,
    };
    let horizontal = axis(w, h, 1, w);
    let x = horizontal.pair().ok()?;
    let y = axis(h, w, w, 1).pair().ok()?;
    let base = match (&x, &y) {
        (Some(a), Some(b)) if agree(a.base, b.base, 0.08, 0.16) => mean_base(a.base, b.base),
        (Some(a), None) | (None, Some(a)) => a.base,
        _ => return None,
    };
    if !base.iter().all(|v| (0.015..=0.94).contains(v)) {
        return None;
    }
    let x = fit_span(x.as_ref(), w, 0.035);
    let y = fit_span(y.as_ref(), h, 0.065);
    let mut saturated = 0;
    let mut bright = 0;
    let mut dark = 0;
    for j in y.clone() {
        for i in x.clone() {
            saturated += usize::from(clipped[j * w + i] != 0);
            let p = horizontal.pixel(i, j);
            bright += usize::from((0..3).filter(|&c| p[c] > 1.20 * base[c]).count() >= 2);
            dark += usize::from((0..3).all(|c| p[c] < 0.015 * base[c]));
        }
    }
    let n = (x.len() * y.len()) as f32;
    if saturated as f32 > 0.001 * n || bright as f32 > 0.01 * n || dark as f32 > 0.025 * n {
        return None;
    }
    Some(Border {
        base,
        area: (x.start, y.start, x.len(), y.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: [u16; 3] = [8400, 5600, 3200];
    const PICTURE: [u16; 3] = [2500, 1800, 1200];

    fn image_for(f: impl Fn(usize, usize) -> [u16; 3]) -> Image {
        let mut image = Image::new(200, 200);
        for y in 0..image.height {
            for (x, p) in image
                .row_mut(y)
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .enumerate()
            {
                *p = f(x, y);
            }
        }
        image
    }

    fn film(x: usize) -> [u16; 3] {
        match x {
            0..8 | 192.. => [0; 3],
            8..20 | 180..192 => BASE,
            _ => PICTURE,
        }
    }

    #[test]
    fn finds_a_pair_on_either_axis_and_excludes_it_from_the_fit() {
        for turn in [false, true] {
            let image = image_for(|x, y| film(if turn { y } else { x }));
            let found = detect(&image, &[0; 40000]).unwrap();
            for (v, b) in found.base.into_iter().zip(BASE) {
                assert!((v * f32::from(FULL_SCALE) - f32::from(b)).abs() < 0.01);
            }
            let (x, y, w, h) = found.area;
            let (start, len) = if turn { (y, h) } else { (x, w) };
            assert_eq!((start, len), (26, 148));
        }
    }

    #[test]
    fn declines_a_missing_edge_or_disagreement_between_edges() {
        let mask = [0; 40000];
        assert!(detect(&image_for(|_, _| PICTURE), &mask).is_none());
        for other in [PICTURE, [8400, 4600, 3200], [FULL_SCALE; 3]] {
            let image = image_for(|x, _| if x >= 180 { other } else { film(x) });
            assert!(detect(&image, &mask).is_none());
        }
        let conflict = image_for(|x, y| {
            if !(16..184).contains(&y) {
                [4600, 3200, 2000]
            } else {
                film(x)
            }
        });
        assert!(detect(&conflict, &mask).is_none());
    }

    #[test]
    fn rejects_clipping_hidden_by_downscaling_and_invalid_dimensions() {
        let image = image_for(|x, _| film(x));
        let mut clipped = [0; 40000];
        clipped[100 * 200 + 10] = 1;
        assert!(detect(&image, &clipped).is_none());
        clipped.fill(0);
        clipped[100 * 200 + 60..100 * 200 + 140].fill(1);
        assert!(detect(&image, &clipped).is_none());
        assert!(detect(&image, &[]).is_none());
        assert!(detect(&Image::new(8, 8), &[0; 64]).is_none());
    }

    #[test]
    fn declines_an_opaque_holder_in_the_picture_or_an_internal_pair() {
        let holder = image_for(|x, y| if y < 46 { [0; 3] } else { film(x) });
        assert!(detect(&holder, &[0; 40000]).is_none());
        let internal = image_for(|x, _| {
            if (36..48).contains(&x) || (152..164).contains(&x) {
                BASE
            } else {
                PICTURE
            }
        });
        assert!(detect(&internal, &[0; 40000]).is_none());
    }
}
