use cestbon_visualization::{AnalysisError, FftAnalyzer};

#[test]
fn public_api_analyzes_a_finite_pcm_window() {
    let mut analyzer = FftAnalyzer::new(16).expect("valid window size");
    let frame = analyzer.analyze(&[1.0; 16]).expect("non-empty input");

    assert_eq!(frame.bin_count(), 9);
    assert!(frame.amplitude(0).expect("DC bin") > 0.9);
}

#[test]
fn public_api_rejects_input_larger_than_the_configured_window() {
    let mut analyzer = FftAnalyzer::new(4).expect("valid window size");

    assert_eq!(
        analyzer.analyze(&[0.0; 5]),
        Err(AnalysisError::InputTooLong { actual: 5, max: 4 })
    );
}

#[test]
fn opposite_stereo_channels_keep_real_rms_and_peak_when_the_mono_spectrum_cancels() {
    use cestbon_visualization::{AnalysisError, FftAnalyzer, SignalLevels};
    let samples = [1., -1., 0., 0.];
    let levels = SignalLevels::measure(&samples).unwrap();
    assert!((levels.rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    assert_eq!(levels.peak, 1.0);
    assert_eq!(
        SignalLevels::measure(&[0., 0.]),
        Some(SignalLevels::default())
    );
    assert_eq!(SignalLevels::measure(&[]), None);
    let mut fft = FftAnalyzer::new(8).unwrap();
    assert!(
        fft.analyze_interleaved(&samples, 2)
            .unwrap()
            .magnitudes()
            .iter()
            .all(|m| *m == 0.)
    );
    assert_eq!(
        fft.analyze_interleaved(&samples[..3], 2),
        Err(AnalysisError::InvalidFrameLayout)
    );
}
