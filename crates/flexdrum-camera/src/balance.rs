//! Automatic calibration for a camera negative with measurable clear film.
//! Work on linear camera values, before the editable Classic correction.
use std::{array, fs, path::Path};

use flexdrum_imaging::{
    Result, curves,
    density::{FULL_SCALE, from_transmittance},
    develop::{self, EngineKind, Film},
    gray_axis::GrayAxis,
    helpers::round14,
    icc::ColorOptions,
    image::Image,
    lut::{self, Interp, Lut},
    settings::{ImageCorrection, ImageSetting},
    tone,
    workflow::default_setting,
};

use crate::{FilmBaseMatch, border};

// A common working base for color negatives. It sets the operating point of
// the Classic curves, not an identification of the film or its backlight.
const BASE: [f32; 3] = [0.4151436, 0.1920784, 0.1119983];
const FULL: f32 = FULL_SCALE as f32;

fn clipping_mask(image: &Image, view: &Image) -> Vec<u8> {
    // Invert the half-open spans of Image::downscale_to. The first sample in
    // a non-integral bin belongs to that bin, not its left neighbour.
    let bin = |p: usize, src: usize, dst: usize| ((p + 1) * dst - 1) / src;
    let mut mask = vec![0; view.width * view.height];
    for y in 0..image.height {
        let row = bin(y, image.height, view.height) * view.width;
        for (x, rgb) in image.row(y).as_chunks::<3>().0.iter().enumerate() {
            if rgb.iter().any(|&v| v >= FULL_SCALE - 1) {
                mask[row + bin(x, image.width, view.width)] = 1;
            }
        }
    }
    mask
}

// Never use metadata as a path. A camera name only selects a file in the
// directory supplied by the caller. A missing table leaves base matching on.
fn camera_table(dir: &Path, make: &str, model: &str) -> Result<Option<Lut>> {
    let stem: String = format!("{make}_{model}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    for name in [stem.as_str(), "default"] {
        let file = dir.join(format!("{name}.cube"));
        if file.is_file() {
            return Lut::parse_cube(&fs::read_to_string(file)?).map(Some);
        }
    }
    Ok(None)
}

fn scale(image: &mut Image, gains: [f32; 3]) {
    for px in image.data.as_chunks_mut::<3>().0 {
        for (v, gain) in px.iter_mut().zip(gains) {
            *v = round14(f32::from(*v) * gain);
        }
    }
}

fn correct(image: &mut Image, table: &Lut) {
    let log: Vec<_> = (0..=FULL_SCALE)
        .map(|v| lut::log_encode(v) as f32)
        .collect();
    for px in image.data.as_chunks_mut::<3>().0 {
        let rgb = table.apply(px.map(|v| log[usize::from(v)]), Interp::Trilinear);
        *px = rgb.map(|v| round14(lut::log_decode(f64::from(v)) as f32));
    }
}

// Measure a second, less sensitive pair of endpoints on a box-filtered
// preview. The 3 by 3 mean reduces the influence of dust and isolated noise.
fn limits(image: &Image) -> ([i64; 3], [i64; 3]) {
    let view = image.downscale(256);
    let mut lo = [i64::from(FULL_SCALE); 3];
    let mut hi = [0; 3];
    let mut rows = vec![[0; 3]; 3 * view.width];
    for y in 0..view.height {
        let mut window = [[0; 3]; 3];
        for (x, px) in view.row(y).as_chunks::<3>().0.iter().enumerate() {
            window[x % 3] = px.map(|v| (FULL * (1. - f32::from(v) / FULL).powi(5)) as i64);
            if x < 2 {
                continue;
            }
            for i in 0..3 {
                rows[(y % 3) * view.width + x][i] =
                    (window[0][i] + window[1][i] + window[2][i]) / 3;
                if y >= 2 {
                    let value =
                        (rows[x][i] + rows[view.width + x][i] + rows[2 * view.width + x][i]) / 3;
                    lo[i] = lo[i].min(value);
                    hi[i] = hi[i].max(value);
                }
            }
        }
    }
    (lo, hi)
}

// Estimate the channel imbalance of midtone neutrals after the negative
// curves. Limit the strength: most photographs do not contain a grey card.
fn gray(image: &Image, c: &ImageCorrection) -> [i64; 3] {
    let view = image.downscale(160);
    let ds: Vec<[f32; 3]> = view
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|p| p.iter().all(|&v| v > 4))
        .map(|p| array::from_fn(|i| from_transmittance(f32::from(p[i]) / (BASE[i] * FULL))))
        .filter(|v: &[f32; 3]| (0.035..2.4).contains(&v[1]))
        .collect();
    let Some(axis) = GrayAxis::fit(&ds) else {
        return [128; 3];
    };
    let curves = curves::final_luts_with(c, false);
    let mut shift = [0.; 3];
    let mut norm = 0.;
    for n in 1..=220 {
        let d = axis.at(n as f32 / 100.);
        let level: [f32; 3] = array::from_fn(|i| {
            let x = (FULL * (BASE[i] * 10f32.powf(-d[i])).sqrt()) as usize;
            f32::from(curves[i][x.min(usize::from(FULL_SCALE))]) / 64.
        });
        let mean = level.iter().sum::<f32>() / 3.;
        if !(55. ..=200.).contains(&mean) {
            continue;
        }
        let w = 1. - ((mean - 127.5) / 73.).powi(2);
        for i in 0..3 {
            shift[i] += w * (level[i] - mean);
        }
        norm += w;
    }
    if norm <= 0. {
        return [128; 3];
    }
    let peak = shift.iter().map(|v| v.abs()).fold(0., f32::max);
    let strength = 0.45 / norm.max(peak / 38.);
    shift.map(|v| (128. + v * strength).round() as i64)
}

fn fit(picture: &Image) -> Result<ImageSetting> {
    let mut s = develop::fit(
        default_setting(Film::ColorNegative),
        EngineKind::Classic,
        picture,
        true,
    )?;
    let c = &mut s.correction;
    let (min, max) = limits(picture);
    let mut lo = c.shadow4();
    let mut hi = c.highlight4();
    for i in 0..3 {
        let j = i + 1;
        let cap = 0.06 * (hi[j] - lo[j]).max(64) as f32;
        lo[j] += (0.75 * (min[i] - lo[j]) as f32).clamp(-cap, 0.).round() as i64;
        hi[j] += (0.75 * (max[i] - hi[j]) as f32).clamp(0., cap).round() as i64;
    }
    c.shadow = Some(lo.to_vec());
    c.highlight = Some(hi.to_vec());
    let [r, g, b] = gray(picture, c);
    c.gray = Some(vec![128, r, g, b]);
    // Keep the same proportional headroom in each channel.
    let mut dark = 0.035f32;
    let mut light = 0.016f32;
    for j in 1..4 {
        let span = (hi[j] - lo[j]).max(1) as f32;
        dark = dark.min(lo[j] as f32 / span);
        light = light.min((FULL - hi[j] as f32) / span);
    }
    for j in 1..4 {
        let span = (hi[j] - lo[j]) as f32;
        lo[j] -= (dark * span).round() as i64;
        hi[j] += (light * span).round() as i64;
    }
    c.shadow = Some(vec![lo[1], lo[1], lo[2], lo[3]]);
    c.highlight = Some(vec![hi[3], hi[1], hi[2], hi[3]]);
    c.contrast = Some(8);
    tone::set_curve(c, 0, &[(0, 0), (57, 82), (255, 255)]);
    Ok(s)
}

fn clipped(picture: &Image, s: &ImageSetting, color: &ColorOptions) -> Result<f32> {
    let mut output = develop::develop(picture, s, 0., 0., false).image;
    color.conversion_for(s)?.apply(&mut output);
    let mut count = 0;
    let mut total = 0;
    for y in (0..output.height).step_by(4) {
        for px in output.row(y).as_chunks::<3>().0.iter().step_by(4) {
            total += 1;
            if px.iter().any(|&v| v <= 16 || v >= FULL_SCALE - 16) {
                count += 1;
            }
        }
    }
    Ok(count as f32 / total as f32)
}

pub(super) fn apply(
    image: &mut Image,
    color: &ColorOptions,
    tables: Option<&Path>,
    make: &str,
    model: &str,
) -> Result<Option<ImageSetting>> {
    let view = image.downscale(1200);
    let Some(edges) = border::detect(&view, &clipping_mask(image, &view)) else {
        return Ok(None);
    };
    let gains = FilmBaseMatch {
        camera: edges.base,
        reference: BASE,
    }
    .gains()?;
    let mut picture = view.cut(edges.area);
    scale(&mut picture, gains);
    let mut setting = fit(&picture)?;
    let table = match tables {
        Some(dir) => camera_table(dir, make, model)?,
        None => None,
    };
    // Compare the two candidate fits on the preview only. Apply the chosen
    // mapping once to the full negative, retaining the holder and film edges.
    let mut use_table = false;
    if let Some(lut) = &table {
        let mut trial = picture.clone();
        correct(&mut trial, lut);
        let candidate = fit(&trial)?;
        let fraction = clipped(&trial, &candidate, color)?;
        if fraction <= 0.01 || fraction - clipped(&picture, &setting, color)? <= 0.005 {
            setting = candidate;
            use_table = true;
        }
    }
    scale(image, gains);
    if let Some(lut) = table.filter(|_| use_table) {
        correct(image, &lut);
    }
    Ok(Some(setting))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_follows_downscale_spans_at_non_integral_boundaries() {
        let mut image = Image::new(5, 5);
        image.row_mut(2)[2 * 3 + 1] = FULL_SCALE;
        let small = image.downscale_to(2, 2);
        assert_eq!(small.pixel(1, 1)[1], FULL_SCALE / 9);
        assert_eq!(clipping_mask(&image, &small), [0, 0, 0, 1]);
    }

    #[test]
    fn no_base_keeps_the_whole_capture_untouched() {
        let mut image = Image::new(80, 100);
        image.data.fill(3200);
        let original = image.clone();
        assert!(
            apply(&mut image, &ColorOptions::default(), None, "", "")
                .unwrap()
                .is_none()
        );
        assert_eq!(original, image);
    }

    fn frame(base: [u16; 3]) -> Image {
        let mut image = Image::new(256, 144);
        for y in 0..image.height {
            for (x, p) in image
                .row_mut(y)
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .enumerate()
            {
                *p = match x {
                    0..8 | 248.. => [0; 3],
                    8..24 | 232..248 => base,
                    _ => base.map(|v| v / 16 * (1 + ((x + y) % 10) as u16)),
                };
            }
        }
        image
    }

    #[test]
    fn channel_exposure_changes_cancel_before_the_editable_fit() {
        let mut a = frame([8192, 6144, 2048]);
        let mut b = frame([4096, 2048, 1024]);
        let fit = |im: &mut Image| {
            apply(im, &ColorOptions::default(), None, "", "")
                .unwrap()
                .unwrap()
        };
        let x = fit(&mut a);
        let y = fit(&mut b);
        assert_eq!((a.width, a.height), (256, 144));
        assert_eq!(a.pixel(0, 50), [0; 3]);
        assert_eq!(a.pixel(11, 50), BASE.map(|v| round14(v * FULL)));
        assert_eq!(a, b);
        assert_eq!(x.correction, y.correction);
        assert_eq!(x.correction.contrast, Some(8));
        assert_eq!(develop::engine(&x), EngineKind::Classic);
        for (lo, hi) in x
            .correction
            .shadow4()
            .into_iter()
            .zip(x.correction.highlight4())
        {
            assert!(lo < hi && hi <= i64::from(FULL_SCALE));
        }
    }

    #[test]
    fn calibration_maps_log_transmission_before_inversion() {
        let lut = Lut::parse_cube(
            "LUT_3D_SIZE 2\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1",
        )
        .unwrap();
        let mut img = Image::from_interleaved(2, vec![150, 2700, 6120, 8100, 101, 900]);
        correct(&mut img, &lut);
        assert_eq!(img.pixel(0, 0), [6120, 2700, 150]);
        assert_eq!(img.pixel(1, 0), [900, 101, 8100]);
    }
}
