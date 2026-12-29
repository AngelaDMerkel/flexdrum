//! FlexColor's color stages after the tone LUT (docs/re/image-pipeline.md §I.5).

use serde::{Deserialize, Serialize};

use crate::curves::{self, MAX, Table};
use crate::helpers::gray_flexcolor;
use crate::icc::Conversion;
use crate::image::Image;
use crate::pipeline::Engine;
use crate::settings::ImageCorrection;

/// The hue regions of selective color correction, `eColorType` 1..6 ("RGBCMY"): the rows and
/// columns of the ColorCorr matrix.
pub const HUES: [&str; 6] = ["Red", "Green", "Blue", "Cyan", "Magenta", "Yellow"];

/// `ColorMap14bit`: selective color correction plus saturation, as 6 hue regions x 3 channels.
pub struct ColorMap {
    /// coef[region][channel], already including saturation, divided by 100 at use.
    coef: [[f32; 3]; 6],
}

impl ColorMap {
    pub fn new(c: &ImageCorrection) -> Option<ColorMap> {
        if !c.apply_cc() {
            return None;
        }
        let cc = c.color_corr().map(|v| v as i16);
        let s = c.saturation.unwrap_or(0) as i16;
        // The bypass test is on the original settings, before combining the columns.
        if cc.iter().all(|&v| i32::from(v) + i32::from(s) == 0) {
            return None;
        }
        // eColorType 1..6 = R,G,B,C,M,Y; cc(row, col) at (row-1)*6 + (col-1).
        let at = |row: usize, col: usize| cc[(row - 1) * 6 + (col - 1)];
        // Channel k loses the columns of the other two primaries and its own complement; the
        // same three regions also get the saturation term.
        const COLS: [[usize; 3]; 3] = [[2, 3, 4], [1, 3, 5], [1, 2, 6]];
        let mut coef = [[0.0; 3]; 6];
        for (region, row) in coef.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                let cols = COLS[k];
                let start = if cols.contains(&(region + 1)) { s } else { 0 };
                *v = f32::from(
                    cols.into_iter()
                        .fold(start, |sum, col| sum.wrapping_add(at(region + 1, col))),
                );
            }
        }
        coef.iter()
            .flatten()
            .any(|v| *v != 0.0)
            .then_some(ColorMap { coef })
    }

    pub fn apply(&self, px: &mut [u16]) {
        let (r, g, b) = (f32::from(px[0]), f32::from(px[1]), f32::from(px[2]));
        let w = [
            (r - g.max(b)).max(0.0),
            (g - r.max(b)).max(0.0),
            (b - r.max(g)).max(0.0),
            (g.min(b) - r).max(0.0),
            (r.min(b) - g).max(0.0),
            (r.min(g) - b).max(0.0),
        ];
        let v = [r, g, b];
        for k in 0..3 {
            let d = (0..6).map(|h| w[h] * self.coef[h][k]).sum::<f32>() / 100.0;
            // Large selective corrections can cross either limit of a signed short.
            // FlexColor truncates to an integer, narrows to 16 bits, then clips to RGB14.
            // A direct float-to-i16 cast would saturate before the clip.
            let corrected = (v[k] - d) as i32 as i16;
            px[k] = i32::from(corrected).clamp(0, MAX) as u16;
        }
    }
}

/// `CImageCorrection::DominantColor` 0x2ebf6c: the hue region (index into [`HUES`]) with the
/// largest of the six weights of `ColorMap14bit`; red when none is above 0, the first on a tie.
pub fn dominant_color(px: [u16; 3]) -> usize {
    let [r, g, b] = px.map(i32::from);
    let w = [
        r - g.max(b),
        g - r.max(b),
        b - r.max(g),
        g.min(b) - r,
        r.min(b) - g,
        r.min(g) - b,
    ];
    let (mut best, mut top) = (0, 0);
    for (i, &v) in w.iter().enumerate() {
        if v > top {
            (best, top) = (i, v);
        }
    }
    best
}

/// `sample` (14-bit, after the tone LUTs) through the setting's color map: the "Corrected color"
/// swatch of FlexColor's color correction window (`TColorCorrWindow::UpdateCorrected`).
pub fn corrected_color(c: &ImageCorrection, sample: [u16; 3]) -> [u16; 3] {
    let mut px = sample;
    if let Some(m) = ColorMap::new(c) {
        m.apply(&mut px);
    }
    px
}

/// Color Info's output values of linear scan pixels: each rendered by `engine` (the setting's
/// per-pixel look, `develop::look_engine`), their integer mean, converted like an export by
/// `conversion`. 14-bit; equal channels for gray output.
pub fn output_sample(engine: &dyn Engine, conversion: &Conversion, patch: &[[u16; 3]]) -> [u16; 3] {
    let rendered = engine.render(&Image::from_interleaved(
        patch.len().max(1),
        if patch.is_empty() {
            vec![0; 3]
        } else {
            patch.as_flattened().to_vec()
        },
    ));
    let n = (rendered.data.len() / 3).max(1) as u64;
    let mut sum = [0u64; 3];
    for px in rendered.data.as_chunks::<3>().0 {
        for (s, &v) in sum.iter_mut().zip(px) {
            *s += u64::from(v);
        }
    }
    let mut mean = Image::from_interleaved(1, sum.map(|s| (s / n) as u16).to_vec());
    conversion.apply(&mut mean);
    [mean.data[0], mean.data[1], mean.data[2]]
}

/// Lightness (`SetLightness` 0x2ea2d8 / `ApplyYGrad` 0x2e8b1c): a shadow-lifting curve on
/// Y = mean(R,G,B), added to each channel. Only positive values do anything.
pub struct Lightness(Table);

impl Lightness {
    pub fn new(c: &ImageCorrection) -> Option<Lightness> {
        let l = c.lightness.unwrap_or(0);
        (l > 0 && c.apply_sliders()).then(|| {
            Lightness(curves::point_curve(&[
                (0, 0),
                (2, 2 + l * 250 / 100),
                (50, 50),
                (255, 255),
            ]))
        })
    }

    pub fn apply(&self, px: &mut [u16]) {
        let y = (333 * (px[0] as i32 + px[1] as i32 + px[2] as i32) / 1000).min(MAX);
        let delta = self.0[y as usize] - y;
        for v in px.iter_mut() {
            *v = (*v as i32 + delta).clamp(0, MAX) as u16;
        }
    }
}

/// How the modern engines derive gray from their three developed channels. Flexdrum's own
/// choice; the classic engine always uses FlexColor's `RGBToGray`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrayMix {
    /// FlexColor's luminance weights ([`gray_flexcolor`]).
    #[default]
    Luminance,
    Red,
    Green,
    Blue,
}

impl GrayMix {
    pub const ALL: [GrayMix; 4] = [
        GrayMix::Luminance,
        GrayMix::Red,
        GrayMix::Green,
        GrayMix::Blue,
    ];

    pub fn apply(self, px: &[u16]) -> u16 {
        match self {
            GrayMix::Luminance => gray_flexcolor(px),
            GrayMix::Red => px[0],
            GrayMix::Green => px[1],
            GrayMix::Blue => px[2],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation_pushes_away_from_gray() {
        let c = ImageCorrection {
            saturation: Some(20),
            ..Default::default()
        };
        let m = ColorMap::new(&c).unwrap();
        let mut px = [10000, 6000, 6000];
        m.apply(&mut px);
        assert_eq!(px[0], 10000);
        assert!(px[1] < 6000 && px[2] < 6000);
        let mut gray = [5000, 5000, 5000];
        m.apply(&mut gray);
        assert_eq!(gray, [5000, 5000, 5000]);
    }

    #[test]
    fn selective_color_narrows_before_clipping() {
        let red = |amount| {
            let mut cc = vec![0; 36];
            cc[0] = amount;
            ImageCorrection {
                color_corr: Some(cc),
                ..Default::default()
            }
        };
        // Green and blue are 5 times red before the signed 16-bit step.
        assert_eq!(
            corrected_color(&red(-500), [4096, 0, 0]),
            [4096, 16383, 16383]
        );
        assert_eq!(corrected_color(&red(-500), [8191, 0, 0]), [8191, 0, 0]);
        assert_eq!(
            corrected_color(&red(500), [8191, 0, 0]),
            [8191, 16383, 16383]
        );

        // At large combined gains even the precision before narrowing matters.
        let mixed = ImageCorrection {
            color_corr: Some(vec![500; 36]),
            saturation: Some(1),
            ..Default::default()
        };
        assert_eq!(
            corrected_color(&mixed, [14237, 11638, 641]),
            [6905, 4280, 0]
        );
    }

    #[test]
    fn saturation_and_selective_color_can_cancel_at_the_bypass_test() {
        let c = ImageCorrection {
            color_corr: Some(vec![-15; 36]),
            saturation: Some(15),
            ..Default::default()
        };
        assert!(ColorMap::new(&c).is_none());
        let disabled = ImageCorrection {
            apply_cc: Some(false),
            saturation: Some(100),
            ..Default::default()
        };
        assert!(ColorMap::new(&disabled).is_none());
    }

    #[test]
    fn shadow_depth_lifts_rgb_together_before_clipping() {
        let mut c = ImageCorrection {
            lightness: Some(50),
            ..Default::default()
        };
        let lift = Lightness::new(&c).unwrap();
        let mut px = [10000, 6000, 3000];
        lift.apply(&mut px);
        assert_eq!(px, [11762, 7762, 4762]);
        let mut red = [16383, 0, 0];
        lift.apply(&mut red);
        assert_eq!(red, [16383, 2097, 2097]);
        c.apply_sliders = Some(false);
        assert!(Lightness::new(&c).is_none());
    }

    #[test]
    fn gray_is_flexcolor_rgb_to_gray() {
        // 2125 + 3577 + 144.2, truncated.
        assert_eq!(gray_flexcolor(&[10000, 5000, 2000]), 5846);
        assert_eq!(gray_flexcolor(&[0, 1, 0]), 0);
        assert_eq!(gray_flexcolor(&[3, 3, 3]), 3);
        assert_eq!(gray_flexcolor(&[16383; 3]), 16383);
        assert_eq!(gray_flexcolor(&[20000, 20000, 20000]), 16383);
    }

    #[test]
    fn gray_mix_picks_a_channel_or_luminance() {
        let px = [10000, 5000, 2000];
        let got = GrayMix::ALL.map(|m| m.apply(&px));
        assert_eq!(got, [5846, 10000, 5000, 2000]);
    }

    /// `DominantColor` over hand-worked pixels: the region with the largest weight, red when
    /// all weights are 0 or below, the lower `eColorType` on a tie.
    #[test]
    fn dominant_color_matches_flexcolor() {
        let cases: [([u16; 3], usize); 9] = [
            ([9000, 4000, 3000], 0),
            ([3000, 9000, 4000], 1),
            ([3000, 4000, 9000], 2),
            ([1000, 8000, 7000], 3),
            ([8000, 1000, 7000], 4),
            ([8000, 7000, 1000], 5),
            ([5000, 5000, 5000], 0),
            // wR = 2000 against wY = 2000 (min(r,g) - b): the tie goes to red.
            ([8000, 6000, 4000], 0),
            // wY = 3000 beats wR = 1000.
            ([8000, 7000, 4000], 5),
        ];
        for (px, want) in cases {
            assert_eq!(dominant_color(px), want, "{px:?}");
        }
    }

    /// The corrected color follows §I.5.1: cc(R, C) = 20 takes 20 % of the red weight off red.
    #[test]
    fn corrected_color_is_the_documented_color_map() {
        let mut cc = vec![0; 36];
        cc[3] = 20;
        let c = ImageCorrection {
            color_corr: Some(cc),
            ..Default::default()
        };
        // wR = 10000 - 4000 = 6000, so r' = 10000 - 6000 * 20 / 100.
        assert_eq!(corrected_color(&c, [10000, 4000, 3000]), [8800, 4000, 3000]);
        assert_eq!(
            corrected_color(&ImageCorrection::default(), [10000, 4000, 3000]),
            [10000, 4000, 3000]
        );
    }

    /// Color Info's output is the rendered patch's integer mean, unconverted here.
    #[test]
    fn output_sample_is_the_mean_of_the_rendered_patch() {
        use crate::icc::{ColorOptions, Source};
        use crate::pipeline::Classic;
        let conv = ColorOptions::unconverted()
            .conversion(Source::Scanner, false)
            .unwrap();
        let c = ImageCorrection {
            saturation: Some(20),
            ..ImageCorrection::positive()
        };
        let e = Classic::new(&c, 2.0, 1.0);
        let patch = [[9000, 5000, 3000], [9100, 5200, 3100], [8800, 5100, 2900]];
        let r = e.render(&Image::from_interleaved(3, patch.as_flattened().to_vec()));
        let want: [u16; 3] = std::array::from_fn(|ch| {
            ((0..3).map(|i| u32::from(r.data[i * 3 + ch])).sum::<u32>() / 3) as u16
        });
        assert_eq!(output_sample(&e, &conv, &patch), want);
        let gray = ImageCorrection {
            mode: Some(2),
            ..ImageCorrection::positive()
        };
        let [a, b, c] = output_sample(&Classic::new(&gray, 2.0, 1.0), &conv, &patch);
        assert!(a == b && b == c);
    }

    #[test]
    fn neutral_settings_have_no_color_stage() {
        assert!(ColorMap::new(&ImageCorrection::default()).is_none());
        assert!(Lightness::new(&ImageCorrection::default()).is_none());
    }
}
