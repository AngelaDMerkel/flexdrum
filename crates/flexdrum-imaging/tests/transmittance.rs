//! Synthetic RGB transmittance for camera-scanned negatives.

use flexdrum_imaging::develop::{self, EngineKind, Film, FitHints};
use flexdrum_imaging::rebate::FilmSample;
use flexdrum_imaging::workflow::{default_setting, image_from_transmittance};

#[test]
fn transmittance_keeps_linear_rgb_in_row_order() {
    let rgb = [
        0.0, 0.5, 1.0, 0.25, 0.75, 0.125, 0.5, 0.0, 0.25, 1.0, 0.75, 0.0,
    ];
    let image = image_from_transmittance(2, 2, &rgb).unwrap();
    assert_eq!((image.width, image.height), (2, 2));
    assert_eq!(image.row(0), [0, 8192, 16383, 4096, 12287, 2048]);
    assert_eq!(image.row(1), [8192, 0, 4096, 16383, 12287, 0]);
}

#[test]
fn normalized_linear_samples_recover_every_14_bit_code() {
    let rgb: Vec<_> = (0..=16383).flat_map(|v| [v as f32 / 16383.0; 3]).collect();
    let image = image_from_transmittance(16384, 1, &rgb).unwrap();
    for x in 0..16384 {
        assert_eq!(image.pixel(x, 0), [x as u16; 3]);
    }
}

#[test]
fn transmittance_rejects_empty_incomplete_and_oversized_images() {
    for (w, h, n) in [
        (0, 1, 0),
        (1, 0, 0),
        (1, 1, 2),
        (1, 1, 4),
        (2, 2, 6),
        (usize::MAX, 2, 3),
        (usize::MAX, 1, 3),
    ] {
        assert!(image_from_transmittance(w, h, &vec![0.5; n]).is_err());
    }
}

#[test]
fn transmittance_rejects_invalid_samples_instead_of_clipping() {
    for t in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.001, 1.001] {
        assert!(image_from_transmittance(2, 1, &[0.5, 0.5, 0.5, 0.5, 0.5, t]).is_err());
    }
}

#[test]
fn denser_film_develops_lighter_in_each_negative_engine() {
    let base = [0.75, 0.5, 0.25];
    let rgb: Vec<_> = (0..64)
        .flat_map(|x| {
            let t = 10f32.powf(-1.5 * x as f32 / 63.0);
            base.map(|b| b * t)
        })
        .collect();
    let image = image_from_transmittance(64, 1, &rgb).unwrap();
    let sample = FilmSample {
        base: Some(base),
        ..FilmSample::default()
    };
    let hints = FitHints {
        sample: Some(&sample),
        ..FitHints::default()
    };
    for engine in EngineKind::ALL {
        let setting = develop::fit_with(
            default_setting(Film::ColorNegative),
            engine,
            &image,
            true,
            hints,
        )
        .unwrap();
        assert_eq!(develop::engine(&setting), engine);
        let positive = develop::develop(&image, &setting, 0.0, 0.0, false).image;
        for c in 0..3 {
            let [thin, mid, dense] = [0, 32, 63].map(|x| positive.pixel(x, 0)[c]);
            assert!(thin < mid && mid < dense, "{engine:?} channel {c}");
        }
    }
}
