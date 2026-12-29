//! Open a camera photograph of a backlit negative. Only an explicit request takes
//! this path. A RAW of an ordinary scene has the same file format and opposite polarity.
//!
//! The camera's white level stands in for open light. These are relative camera
//! samples, with no measured transform to a particular scanner or densitometer.

mod balance;
mod border;

use std::{path::Path, sync::Arc};

use flexdrum_imaging::{
    Error, Result,
    density::FULL_SCALE,
    develop::{self, EngineKind, Film},
    document::{DateTime, SOFTWARE, ScanDocument, SourceInfo, flexdrum_metadata},
    icc::{ColorOptions, InputProfile, OutputSpace},
    image::Image,
    metadata::{CAMERA_MAKE, CAMERA_MODEL, UNSPECIFIED_DEVICE_TYPE},
    orient::Orient,
    settings::ImageSetting,
    workflow::{default_setting, image_from_transmittance},
};
use rawler::{
    RawImage, RawImageData,
    decoders::FormatHint,
    imgop::{
        Dim2, Point, Rect,
        sensor::{Demosaic, bayer::ppg::PPGDemosaic},
    },
    pixarray::PixF32,
    rawimage::RawPhotometricInterpretation,
    rawsource::RawSource,
};

/// Opens an integer Bayer NEF, CR2, CR3 or ARW in memory, with an editable Classic
/// color negative setting. The original file is only read. No 3F or sidecar is made.
pub fn open_negative(path: &Path) -> Result<ScanDocument> {
    open(path, [1.; 3], None)
}

/// Two measurements of clear, processed film, in linear RGB as fractions of full scale.
/// Exclude the holder, lettering, sprocket holes and clipped areas from both measurements.
#[derive(Clone, Copy, Debug)]
pub struct FilmBaseMatch {
    /// Unexposed film in the camera capture, with the same light and exposure as the picture.
    pub camera: [f32; 3],
    /// Desired film base, for example from [a scanner rebate](flexdrum_imaging::rebate::sample).
    pub reference: [f32; 3],
}

impl FilmBaseMatch {
    fn gains(self) -> Result<[f32; 3]> {
        let usable = (1. / f32::from(FULL_SCALE))..1.;
        if !self
            .camera
            .into_iter()
            .chain(self.reference)
            .all(|v| usable.contains(&v))
        {
            return Err(Error::Format(
                "Film base must be measurable and below full scale in every channel".into(),
            ));
        }
        Ok(std::array::from_fn(|c| self.reference[c] / self.camera[c]))
    }
}

/// Like [`open_negative`], scaling each channel to match a measured film base before
/// fitting Classic. This preserves density relative to the base up to clipping at full
/// scale. It cannot correct uneven lighting or differences in spectral sensitivity.
pub fn open_negative_with_base(path: &Path, base: FilmBaseMatch) -> Result<ScanDocument> {
    open(path, base.gains()?, None)
}

/// Fit a camera negative to the picture between two clear film edges, when found.
/// Keep the entire capture. If the edges are uncertain, use the regular camera fit.
/// Optional camera tables map log transmission to log transmission before inversion.
/// Use the log encoding of [the scanner LUT](flexdrum_imaging::lut) on both sides.
/// In the table directory, the camera make and model joined by an underscore
/// select a .cube file. Replace punctuation and spaces with underscores, except
/// for hyphens. An unmatched camera uses default.cube if present.
pub fn open_negative_balanced(
    path: &Path,
    input: Arc<InputProfile>,
    tables: Option<&Path>,
) -> Result<ScanDocument> {
    // Make the clipping decision in one fixed output space. Changing export
    // preferences must not change the underlying negative on the next open.
    let color = ColorOptions {
        rgb: OutputSpace::Srgb,
        input: Some(input),
        ..Default::default()
    };
    open(path, [1.; 3], Some((&color, tables)))
}

fn open(
    path: &Path,
    gains: [f32; 3],
    automatic: Option<(&ColorOptions, Option<&Path>)>,
) -> Result<ScanDocument> {
    // Some decoder errors (including broken metadata) are panics in Rawler.
    let (mut image, orientation, make, model) =
        std::panic::catch_unwind(|| read(path, gains))
            .map_err(|_| Error::Format("Cannot decode the camera RAW file".into()))??;
    let fit = match automatic {
        Some((color, tables)) => balance::apply(&mut image, color, tables, &make, &model)?,
        None => None,
    };
    document(image, orientation, make, model, fit)
}

fn read(path: &Path, gains: [f32; 3]) -> Result<(Image, Orient, String, String)> {
    let src = RawSource::new(path)?;
    let err = |e: rawler::RawlerError| Error::Format(e.to_string());
    let decoder = rawler::get_decoder(&src).map_err(err)?;
    if !matches!(
        decoder.format_hint(),
        FormatHint::NEF | FormatHint::CR2 | FormatHint::CR3 | FormatHint::ARW
    ) {
        return Err(Error::Format("Select a NEF, CR2, CR3 or ARW file".into()));
    }
    let params = Default::default();
    let metadata = decoder.raw_metadata(&src, &params).map_err(err)?;
    let raw = decoder.raw_image(&src, &params, false).map_err(err)?;
    let orientation = metadata
        .exif
        .orientation
        .unwrap_or(raw.orientation.to_u16());
    let (make, model) = (raw.clean_make.clone(), raw.clean_model.clone());
    Ok((linear_image(raw, gains)?, orient(orientation), make, model))
}

fn linear_image(mut raw: RawImage, gains: [f32; 3]) -> Result<Image> {
    let (w, h) = (raw.width, raw.height);
    let area = raw
        .crop_area
        .or(raw.active_area)
        .unwrap_or(Rect::new(Point::zero(), Dim2::new(w, h)));
    let RawPhotometricInterpretation::Cfa(cfa) = &raw.photometric else {
        return Err(Error::Format("Expected a Bayer RAW".into()));
    };
    if raw.cpp != 1
        || cfa.cfa.width != 2
        || cfa.cfa.height != 2
        || !matches!(cfa.cfa.name.as_str(), "RGGB" | "GRBG" | "GBRG" | "BGGR")
        || !matches!(&raw.data, RawImageData::Integer(v) if w.checked_mul(h) == Some(v.len()))
        || !w.is_multiple_of(2)
        || !h.is_multiple_of(2)
        || area.width() < 8
        || area.height() < 8
        || area.x().checked_add(area.width()).is_none_or(|end| end > w)
        || area
            .y()
            .checked_add(area.height())
            .is_none_or(|end| end > h)
    {
        return Err(Error::Format("Unsupported camera mosaic or crop".into()));
    }
    if raw.blacklevel.cpp != 1
        || !matches!(
            (
                raw.blacklevel.width,
                raw.blacklevel.height,
                raw.blacklevel.levels.len()
            ),
            (1, 1, 1) | (2, 2, 4)
        )
        || !matches!(raw.whitelevel.0.len(), 1 | 4)
        || raw
            .blacklevel
            .as_bayer_array()
            .into_iter()
            .zip(raw.whitelevel.as_bayer_array())
            .any(|(black, white)| !black.is_finite() || black >= white)
    {
        return Err(Error::Format("Invalid camera black or white level".into()));
    }
    // Black subtraction and white normalization precede interpolation. No camera
    // white balance, display curve or inversion belongs on the negative.
    raw.apply_scaling()
        .map_err(|e| Error::Format(e.to_string()))?;
    let (RawImageData::Float(v), RawPhotometricInterpretation::Cfa(cfa)) =
        (raw.data, raw.photometric)
    else {
        return Err(Error::Format("Expected a scaled Bayer RAW".into()));
    };
    let pixels = PixF32::new_with(v, w, h);
    let mut rgb = PPGDemosaic::new()
        .demosaic(&pixels, &cfa.cfa, &cfa.colors, area)
        .into_flatten();
    drop(pixels);
    // Limit interpolation overshoot before scaling. Keep non-finite samples for
    // the adapter to reject and round only once, after matching the base.
    for pixel in rgb.as_chunks_mut::<3>().0 {
        for (t, gain) in pixel.iter_mut().zip(gains) {
            if t.is_finite() {
                *t = (t.clamp(0., 1.) * gain).min(1.);
            }
        }
    }
    image_from_transmittance(area.width(), area.height(), &rgb)
}

fn orient(exif: u16) -> Orient {
    let (turns, mirror) = match exif {
        2 => (0, true),
        3 => (2, false),
        4 => (2, true),
        5 => (3, true),
        6 => (1, false),
        7 => (1, true),
        8 => (3, false),
        _ => return Orient::IDENTITY,
    };
    Orient { turns, mirror }
}

fn document(
    image: Image,
    orientation: Orient,
    make: String,
    model: String,
    fit: Option<ImageSetting>,
) -> Result<ScanDocument> {
    let setting = if let Some(s) = fit {
        s
    } else {
        // Film edges and the holder can dominate Auto. Leave 5% per edge out of
        // the initial fit, keeping every pixel of the camera crop in the document.
        let view = image.downscale(1024);
        let (x, y) = (view.width / 20, view.height / 20);
        let picture = view.cut((x, y, view.width - 2 * x, view.height - 2 * y));
        develop::fit(
            default_setting(Film::ColorNegative),
            EngineKind::Classic,
            &picture,
            true,
        )?
    };

    // Film resolution and scanner noise are unknown. Device type 2 is unspecified:
    // type 1 would require a native FlexColor camera capture block.
    let source = SourceInfo {
        approved: true,
        device_type: UNSPECIFIED_DEVICE_TYPE,
        scanner_model: 0,
        dark_std_dev: 0.,
        created: DateTime::now(),
        scan_ppi: 0,
        frame: 0,
        flag: false,
        application: SOFTWARE.into(),
        scanner: String::new(),
        approval_level: 0,
    };
    let mut metadata = flexdrum_metadata(0., SOFTWARE);
    metadata.extra.insert(CAMERA_MAKE.into(), make.into());
    metadata.extra.insert(CAMERA_MODEL.into(), model.into());
    Ok(ScanDocument::new(
        image,
        0.,
        orientation.apply_to(setting),
        metadata,
        source,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flexdrum_imaging::ScanDocumentExt;
    use rawler::{
        cfa::{CFA, PlaneColor},
        rawimage::{BlackLevel, CFAConfig, WhiteLevel},
    };

    fn mosaic(pattern: &str) -> RawImage {
        mosaic_with_levels(pattern, [3072, 2048, 1024])
    }

    fn mosaic_with_levels(pattern: &str, levels: [u16; 3]) -> RawImage {
        let cfa = CFA::new(pattern);
        let black = [64_u16, 96, 80, 72];
        let mut data = Vec::new();
        for y in 0..20 {
            for x in 0..24 {
                let offset = black[(y % 2) * 2 + x % 2];
                data.push(offset + levels[cfa.color_at(y, x)]);
            }
        }
        RawImage::new_with_data(
            Default::default(),
            RawImageData::Integer(data),
            24,
            20,
            1,
            [1., 2., 3., 1.],
            RawPhotometricInterpretation::Cfa(CFAConfig::new(&cfa, &PlaneColor::new("RGB"))),
            Some(BlackLevel::new(&black, 2, 2, 1)),
            Some(WhiteLevel::new(black.map(|x| u32::from(x) + 4096).to_vec())),
            false,
        )
    }

    #[test]
    fn camera_levels_and_odd_crop_preserve_linear_color_on_each_bayer_layout() {
        for pattern in ["RGGB", "BGGR", "GRBG", "GBRG"] {
            let mut raw = mosaic(pattern);
            raw.crop_area = Some(Rect::new(Point::new(3, 1), Dim2::new(16, 16)));
            let image = linear_image(raw, [1.; 3]).unwrap();
            assert_eq!((image.width, image.height), (16, 16));
            for &rgb in image.data.as_chunks::<3>().0 {
                assert_eq!(rgb, [12287, 8192, 4096], "{pattern}");
            }
        }
    }

    #[test]
    fn matching_the_base_keeps_relative_densities_and_limits_open_light() {
        let base = FilmBaseMatch {
            camera: [0.75, 0.5, 0.25],
            reference: [0.5, 0.25, 0.125],
        };
        let gains = base.gains().unwrap();
        let image = linear_image(mosaic("RGGB"), gains).unwrap();
        assert_eq!(image.pixel(8, 8), [8192, 4096, 2048]);

        // Half as much light through the picture as through the rebate.
        let raw = mosaic_with_levels("RGGB", [1536, 1024, 512]);
        let image = linear_image(raw, gains).unwrap();
        assert_eq!(image.pixel(8, 8), [4096, 2048, 1024]);

        let reverse = FilmBaseMatch {
            camera: base.reference,
            reference: base.camera,
        };
        let bright = linear_image(mosaic("RGGB"), reverse.gains().unwrap()).unwrap();
        assert_eq!(bright.pixel(8, 8), [FULL_SCALE, FULL_SCALE, 8192]);
    }

    #[test]
    fn rejects_unmeasurable_or_clipped_bases_on_either_side() {
        for bad in [
            0.,
            -0.1,
            f32::MIN_POSITIVE,
            1.,
            1.1,
            f32::NAN,
            f32::INFINITY,
        ] {
            let invalid = [0.4, bad, 0.1];
            let valid = [0.5; 3];
            for (camera, reference) in [(invalid, valid), (valid, invalid)] {
                assert!(FilmBaseMatch { camera, reference }.gains().is_err());
            }
        }
    }

    #[test]
    fn invalid_crop_levels_and_data_fail_before_interpolation() {
        let mut raw = mosaic("RGGB");
        raw.crop_area = Some(Rect::new(Point::new(usize::MAX, 0), Dim2::new(16, 16)));
        assert!(linear_image(raw, [1.; 3]).is_err());
        let mut raw = mosaic("RGGB");
        raw.whitelevel = WhiteLevel::new(vec![72]);
        assert!(linear_image(raw, [1.; 3]).is_err());
        let mut raw = mosaic("RGGB");
        raw.data = RawImageData::Integer(vec![0; 1]);
        assert!(linear_image(raw, [1.; 3]).is_err());
    }

    #[test]
    fn open_keeps_the_negative_and_orients_only_the_development() {
        let mut image = Image::new(100, 60);
        for y in 0..60 {
            for x in 0..100 {
                let t = 12_000 - x as u16 * 100;
                image.row_mut(y)[3 * x..3 * x + 3].copy_from_slice(&[t, t / 2, t / 4]);
            }
        }
        let mut bordered = image.clone();
        for y in 0..60 {
            bordered.row_mut(y)[..15].fill(0);
        }
        let doc = document(
            bordered.clone(),
            orient(6),
            "Test".into(),
            "Camera".into(),
            None,
        )
        .unwrap();
        let control = document(image, orient(1), "Test".into(), "Camera".into(), None).unwrap();
        let setting = doc.current();
        assert_eq!(develop::film(&setting), Film::ColorNegative);
        assert_eq!(develop::engine(&setting), EngineKind::Classic);
        assert_eq!(setting.correction, control.current().correction);
        assert_eq!(*doc.image.load().unwrap(), bordered);
        assert!(doc.settings.metadata.as_ref().unwrap().scanner.is_none());
        let positive = doc.render().unwrap().0;
        assert_eq!((positive.width, positive.height), (60, 100));
        assert!(positive.pixel(30, 15)[1] < positive.pixel(30, 85)[1]);
    }
}
