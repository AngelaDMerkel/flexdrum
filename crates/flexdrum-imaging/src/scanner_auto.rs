//! Interactive Classic Auto on the scanner's uncorrected preview.
//!
//! The 3F preview has 14-bit gamma-2 samples. Keep them in that encoding:
//! converting to integer linear light and back loses low-end precision.
//! Measure the selected area on this fixed grid, independent of viewer zoom.
use std::path::Path;

use crate::{
    curves,
    density::FULL_SCALE,
    image::{Image, gamma2_lut},
    settings::ImageCorrection,
    tiff::{TiffFile, tag},
};

#[derive(Debug)]
pub struct Preview(Image);

impl Preview {
    /// Use the same preview as a native 3F save for a capture without a stored preview.
    pub fn from_linear(image: &Image) -> Self {
        let mut codes = image.downscale(1024);
        let table = gamma2_lut();
        for v in &mut codes.data {
            *v = table[usize::from((*v).min(FULL_SCALE))];
        }
        Self(codes)
    }

    /// Read only the scanner's IFD2. A missing or unsuitable preview falls
    /// back to the working copy. Do not interpret an ordinary multi-page TIFF.
    pub fn read_3f(path: &Path) -> Option<Self> {
        let mut file = TiffFile::open(path).ok()?;
        file.ifds.first()?.get(tag::SETTINGS_XML)?;
        let ifd = file.ifds.get(2)?;
        let w = ifd.uint(file.order, tag::IMAGE_WIDTH)?;
        let h = ifd.uint(file.order, tag::IMAGE_LENGTH)?;
        if w.min(h) < 3
            || w.max(h) > 2048
            || ifd.uint(file.order, tag::SAMPLES_PER_PIXEL) != Some(3)
            || ifd.uint(file.order, tag::BITS_PER_SAMPLE) != Some(16)
        {
            return None;
        }
        let mut pixels = file.read_pixels(2).ok()?;
        for v in &mut pixels.data {
            *v >>= 2;
        }
        Some(Self(Image::from_interleaved(pixels.width, pixels.data)))
    }

    /// Refit only the shadow and highlight entries. Auto % offsets apply to
    /// the measured interval, not to fractions of a histogram's population.
    pub fn apply(&self, c: &mut ImageCorrection, region: Option<(f32, f32, f32, f32)>) {
        let image = &self.0;
        let (x, y, w, h) = region.unwrap_or((0., 0., 1., 1.));
        // Truncate the origin and extent independently in preview pixels.
        let span = |start: f32, len: f32, n: usize| {
            let start = ((start * n as f32) as usize).min(n);
            let count = ((len * n as f32) as usize).min(n - start);
            start..start + count
        };
        let cols = span(x, w, image.width);
        let rows = span(y, h, image.height);
        if cols.len() < 3 || rows.len() < 3 {
            return;
        }
        let map = curves::gamma_neg(c.film(), c.enhanced_shadow.unwrap_or(false));
        let mut low = [i64::from(FULL_SCALE); 3];
        let mut high = [0; 3];
        let mut buffer = vec![[0_u16; 3]; 3 * (cols.len() - 2)];
        let stride = cols.len() - 2;
        // The horizontal and vertical means each truncate. A single division
        // by nine would give different endpoints for fractional horizontal means.
        for (j, y) in rows.enumerate() {
            let mut recent = [[0; 3]; 3];
            let line = &image.row(y)[cols.start * 3..cols.end * 3];
            for (i, px) in line.as_chunks::<3>().0.iter().enumerate() {
                recent[i % 3] = px.map(|v| map[usize::from(v)] as u16);
                if i < 2 {
                    continue;
                }
                let x = i - 2;
                for channel in 0..3 {
                    buffer[(j % 3) * stride + x][channel] =
                        (recent[0][channel] + recent[1][channel] + recent[2][channel]) / 3;
                    if j >= 2 {
                        let m = i64::from(
                            (buffer[x][channel]
                                + buffer[stride + x][channel]
                                + buffer[2 * stride + x][channel])
                                / 3,
                        );
                        low[channel] = low[channel].min(m);
                        high[channel] = high[channel].max(m);
                    }
                }
            }
        }
        if !c.remove_cast_shadow.unwrap_or(false) {
            low = [*low.iter().min().unwrap(); 3];
        }
        if !c.remove_cast_highlight.unwrap_or(false) {
            high = [*high.iter().max().unwrap(); 3];
        }
        let auto = |p: Option<i64>| p.unwrap_or(0).clamp(-128, 127);
        let mut shadow = c.shadow4();
        let mut highlight = c.highlight4();
        for i in 0..3 {
            let width = high[i] - low[i];
            shadow[i + 1] =
                (low[i] + auto(c.auto_shadow) * width / 100).clamp(0, i64::from(FULL_SCALE));
            highlight[i + 1] =
                (high[i] - auto(c.auto_highlight) * width / 100).clamp(0, i64::from(FULL_SCALE));
        }
        // The histogram controls track the channel bounds on the 8-bit
        // display scale. The individual channel measurements remain 14-bit.
        let min = *shadow[1..].iter().min().unwrap();
        let max = *highlight[1..].iter().max().unwrap();
        if shadow[0] >> 6 != min >> 6 {
            shadow[0] = min & !63;
        }
        if highlight[0] >> 6 != max >> 6 {
            highlight[0] = max & !63;
        }
        c.shadow = Some(shadow.to_vec());
        c.highlight = Some(highlight.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::{Film, default_setting};

    fn ramp() -> Preview {
        Preview(Image::from_interleaved(
            6,
            (0..90).map(|v| v * 91).collect(),
        ))
    }

    #[test]
    fn applies_the_negative_curve_before_measuring_each_channel() {
        for (enhanced, low, high) in [
            (false, [8031, 7856, 7682], [14835, 14740, 14641]),
            (true, [8896, 8730, 8565], [15041, 14959, 14872]),
        ] {
            let mut c = default_setting(Film::ColorNegative).correction;
            c.enhanced_shadow = Some(enhanced);
            c.contrast = Some(8);
            ramp().apply(&mut c, None);
            assert_eq!(c.shadow4()[1..], low);
            assert_eq!(c.highlight4()[1..], high);
            assert_eq!(c.contrast, Some(8));
        }
    }

    #[test]
    fn cast_and_signed_offsets_use_the_original_span() {
        let mut c = default_setting(Film::ColorNegative).correction;
        c.remove_cast_shadow = Some(false);
        c.remove_cast_highlight = Some(false);
        c.auto_shadow = Some(-1);
        c.auto_highlight = Some(3);
        ramp().apply(&mut c, None);
        assert_eq!(c.shadow4()[1..], [7682 - 71; 3]);
        assert_eq!(c.highlight4()[1..], [14835 - 214; 3]);
        assert_eq!(c.shadow4()[0], (7682 - 71) & !63);
        assert_eq!(c.highlight4()[0], (14835 - 214) & !63);
    }

    #[test]
    fn truncates_twice_and_includes_the_bottom_right_sample() {
        let mut image = Image::new(4, 4);
        // Row means of 0, 0, 1 give 0. A single division by nine gives 1.
        for (y, v) in [2, 2, 5].into_iter().enumerate() {
            image.row_mut(y)[6] = v;
        }
        image.row_mut(3)[11] = 9000;
        let mut c = ImageCorrection::positive();
        c.remove_cast_shadow = Some(true);
        c.remove_cast_highlight = Some(true);
        Preview(image).apply(&mut c, None);
        assert_eq!(c.shadow4()[1..], [0; 3]);
        assert_eq!(c.highlight4()[1..], [0, 0, 1000]);
    }

    #[test]
    fn truncates_the_origin_and_size_separately_and_leaves_tiny_areas_alone() {
        let mut c = default_setting(Film::ColorNegative).correction;
        let original = c.clone();
        ramp().apply(&mut c, Some((0., 0., 0.49, 1.)));
        assert_eq!(c, original);
        // Width 3.9 at x=1.8 gives three pixels starting at column one.
        let mut expected = c.clone();
        let p = ramp();
        Preview(p.0.cut((1, 0, 3, 5))).apply(&mut expected, None);
        p.apply(&mut c, Some((0.3, 0., 0.65, 1.)));
        assert_eq!(c, expected);
    }
}
