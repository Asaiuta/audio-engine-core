use super::*;
use crate::audio_block::AudioBlockError;
use crate::dsp::linear_to_db;

#[derive(Debug, PartialEq, Eq)]
struct DynamicLoudnessState {
    filter_state: Vec<(u64, u64)>,
    smoother_state: Vec<(u64, u64, u64, usize)>,
    pre_gain_smoother_state: (u64, u64, u64, usize),
    last_applied_gains: [u64; LOUDNESS_BANDS_N],
    active_bands: [bool; LOUDNESS_BANDS_N],
    active_band_mask: u8,
    loudness_factor: u64,
    sample_rate: u64,
}

fn dynamic_loudness_state(processor: &DynamicLoudness) -> DynamicLoudnessState {
    DynamicLoudnessState {
        filter_state: processor
            .filters
            .iter()
            .flatten()
            .map(|filter| (filter.state.z1.to_bits(), filter.state.z2.to_bits()))
            .collect(),
        smoother_state: processor
            .smoothers
            .iter()
            .map(|smoother| {
                (
                    smoother.current.to_bits(),
                    smoother.target.to_bits(),
                    smoother.coeff.to_bits(),
                    smoother.samples_remaining,
                )
            })
            .collect(),
        pre_gain_smoother_state: (
            processor.pre_gain_smoother.current.to_bits(),
            processor.pre_gain_smoother.target.to_bits(),
            processor.pre_gain_smoother.coeff.to_bits(),
            processor.pre_gain_smoother.samples_remaining,
        ),
        last_applied_gains: processor.last_applied_gains.map(f64::to_bits),
        active_bands: processor.active_bands,
        active_band_mask: processor.active_band_mask,
        loudness_factor: processor.current_loudness_factor.to_bits(),
        sample_rate: processor.sample_rate.to_bits(),
    }
}

fn process_with_reference_kernel(processor: &mut DynamicLoudness, buffer: &mut [f64]) {
    processor
        .pre_gain_smoother
        .set_target(processor.pre_gain_target());
    let frames = buffer.len() / processor.channels;
    for chunk_start in (0..frames).step_by(BLOCK_SIZE) {
        let chunk_end = (chunk_start + BLOCK_SIZE).min(frames);
        let chunk_frames = chunk_end - chunk_start;
        for band in 0..processor.smoothers.len() {
            let gain = processor.smoothers[band].next_block(chunk_frames);
            processor.apply_band_gain_if_changed(band, gain);
        }
        let pre_gain = processor.pre_gain_smoother.next_block(chunk_frames);
        processor.process_samples_range_reference_for_test(
            buffer,
            chunk_start,
            chunk_end,
            pre_gain,
        );
    }
}

#[test]
fn process_tracks_block_coefficient_ramp_within_buffer() {
    let make = || {
        let mut dl = DynamicLoudness::new_validated(2, 44_100.0);
        dl.set_strength(1.0);
        dl.set_volume(0.05);
        dl
    };
    let frames = BLOCK_SIZE * 4 + 17;
    let input: Vec<f64> = (0..frames * 2)
        .map(|i| ((i as f64) * 0.013).sin() * 0.3)
        .collect();
    let mut whole = make();
    let mut wbuf = input.clone();
    whole.process_validated(&mut wbuf);
    let mut chunked = make();
    let mut cbuf = input.clone();
    for cs in (0..frames).step_by(BLOCK_SIZE) {
        let ce = (cs + BLOCK_SIZE).min(frames);
        chunked.process_validated(&mut cbuf[cs * 2..ce * 2]);
    }
    for (w, c) in wbuf.iter().zip(&cbuf) {
        assert!((w - c).abs() < 1e-9, "{} vs {}", w, c);
    }
}

fn rbj_peaking_coeffs(freq: f64, gain_db: f64, q: f64, sample_rate: f64) -> BiquadCoeffs {
    if gain_db.abs() < 0.0001 {
        return BiquadCoeffs::default();
    }

    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha = sin_w0 / (2.0 * q);

    let b0 = 1.0 + alpha * a;
    let b1 = -2.0 * cos_w0;
    let b2 = 1.0 - alpha * a;
    let a0 = 1.0 + alpha / a;
    let a1 = -2.0 * cos_w0;
    let a2 = 1.0 - alpha / a;

    BiquadCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn rbj_low_shelf_coeffs(freq: f64, gain_db: f64, sample_rate: f64) -> BiquadCoeffs {
    if gain_db.abs() < 0.0001 {
        return BiquadCoeffs::default();
    }

    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha = sin_w0 / std::f64::consts::SQRT_2;
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

    let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
    let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
    let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
    let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
    let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
    let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

    BiquadCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn rbj_high_shelf_coeffs(freq: f64, gain_db: f64, sample_rate: f64) -> BiquadCoeffs {
    if gain_db.abs() < 0.0001 {
        return BiquadCoeffs::default();
    }

    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha = sin_w0 / std::f64::consts::SQRT_2;
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

    let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
    let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
    let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
    let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
    let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
    let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

    BiquadCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn assert_coeffs_bit_equal(actual: &BiquadCoeffs, expected: &BiquadCoeffs) {
    assert_eq!(actual.b0.to_bits(), expected.b0.to_bits(), "b0");
    assert_eq!(actual.b1.to_bits(), expected.b1.to_bits(), "b1");
    assert_eq!(actual.b2.to_bits(), expected.b2.to_bits(), "b2");
    assert_eq!(actual.a1.to_bits(), expected.a1.to_bits(), "a1");
    assert_eq!(actual.a2.to_bits(), expected.a2.to_bits(), "a2");
}

fn response_db(coeffs: BiquadCoeffs, frequency: f64, sample_rate: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * frequency / sample_rate;
    let (sin_w, cos_w) = w.sin_cos();
    let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
    let numerator_re = coeffs.b0 + coeffs.b1 * cos_w + coeffs.b2 * cos_2w;
    let numerator_im = -coeffs.b1 * sin_w - coeffs.b2 * sin_2w;
    let denominator_re = 1.0 + coeffs.a1 * cos_w + coeffs.a2 * cos_2w;
    let denominator_im = -coeffs.a1 * sin_w - coeffs.a2 * sin_2w;
    let numerator = numerator_re.hypot(numerator_im);
    let denominator = denominator_re.hypot(denominator_im);
    20.0 * (numerator / denominator).log10()
}

#[test]
fn test_cached_geometry_coefficients_match_rbj_reference() {
    let cases = [
        (FilterType::LowShelf, 40.0, 0.7, 12.0, 192_000.0),
        (FilterType::Peaking, 100.0, 0.9, -12.0, 44_100.0),
        (FilterType::Peaking, 3000.0, 0.9, 20.0, 48_000.0),
        (FilterType::HighShelf, 12000.0, 0.7, -20.0, 44_100.0),
    ];

    for (filter_type, freq, q, gain, sample_rate) in cases {
        let mut filter = match filter_type {
            FilterType::Peaking => BiquadFilter::peaking(freq, 0.0, q, sample_rate),
            FilterType::LowShelf => BiquadFilter::low_shelf(freq, 0.0, sample_rate),
            FilterType::HighShelf => BiquadFilter::high_shelf(freq, 0.0, sample_rate),
        };
        filter.set_gain_db(gain);

        let expected = match filter_type {
            FilterType::Peaking => rbj_peaking_coeffs(freq, gain, q, sample_rate),
            FilterType::LowShelf => rbj_low_shelf_coeffs(freq, gain, sample_rate),
            FilterType::HighShelf => rbj_high_shelf_coeffs(freq, gain, sample_rate),
        };
        for (actual, expected) in [
            (filter.coeffs.b0, expected.b0),
            (filter.coeffs.b1, expected.b1),
            (filter.coeffs.b2, expected.b2),
            (filter.coeffs.a1, expected.a1),
            (filter.coeffs.a2, expected.a2),
        ] {
            assert!((actual - expected).abs() <= 1.0e-12);
        }
        for probe in [20.0, freq, (freq * 2.0).min(sample_rate * 0.49)] {
            let actual_db = response_db(filter.coeffs, probe, sample_rate);
            let expected_db = response_db(expected, probe, sample_rate);
            assert!(
                (actual_db - expected_db).abs() <= 1.0e-9,
                "{filter_type:?} {probe} Hz: {actual_db} vs {expected_db}"
            );
        }
    }
}

#[test]
fn sample_rate_change_preserves_control_and_smoother_state_but_resets_filters() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_strength(0.37);
    dl.set_volume_db(-30.0);
    let mut input = vec![0.25; BLOCK_SIZE * 4 * 2];
    dl.process_validated(&mut input);
    let factor = dl.current_loudness_factor;
    let old_smoother_coeffs = dl
        .smoothers
        .iter()
        .map(|smoother| smoother.coeff)
        .collect::<Vec<_>>();
    let smoother_state = dl
        .smoothers
        .iter()
        .map(|smoother| {
            (
                smoother.current,
                smoother.target,
                smoother.samples_remaining,
            )
        })
        .collect::<Vec<_>>();
    assert!(dl
        .filters
        .iter()
        .flatten()
        .any(|filter| filter.state.z1 != 0.0 || filter.state.z2 != 0.0));

    dl.set_sample_rate(96_000.0).unwrap();

    assert_eq!(dl.sample_rate, 96_000.0);
    assert_eq!(dl.strength, 0.37);
    assert_eq!(dl.current_loudness_factor, factor);
    for ((smoother, expected), old_coeff) in dl
        .smoothers
        .iter()
        .zip(smoother_state)
        .zip(old_smoother_coeffs)
    {
        assert_eq!(
            (
                smoother.current,
                smoother.target,
                smoother.samples_remaining
            ),
            expected
        );
        assert!(smoother.coeff > old_coeff);
    }
    assert!(dl
        .filters
        .iter()
        .flatten()
        .all(|filter| filter.state.z1 == 0.0 && filter.state.z2 == 0.0));
}

#[test]
fn test_cached_geometry_rebuilds_on_sample_rate_change() {
    let mut filter = BiquadFilter::peaking(1000.0, 6.0, 1.0, 44_100.0);
    filter.set_sample_rate(96_000.0);
    filter.set_gain_db(6.0);

    let expected = rbj_peaking_coeffs(1000.0, 6.0, 1.0, 96_000.0);
    assert_coeffs_bit_equal(&filter.coeffs, &expected);
    assert_eq!(filter.geometry.sample_rate, 96_000.0);
}

#[test]
fn test_cached_geometry_extreme_gains_stay_finite() {
    for gain in [-20.0, -12.0, 0.0, 12.0, 20.0] {
        for mut filter in [
            BiquadFilter::low_shelf(40.0, 0.0, 192_000.0),
            BiquadFilter::peaking(1000.0, 0.0, 1.0, 48_000.0),
            BiquadFilter::high_shelf(12000.0, 0.0, 44_100.0),
        ] {
            filter.set_gain_db(gain);
            assert!(filter.coeffs.b0.is_finite());
            assert!(filter.coeffs.b1.is_finite());
            assert!(filter.coeffs.b2.is_finite());
            assert!(filter.coeffs.a1.is_finite());
            assert!(filter.coeffs.a2.is_finite());
        }
    }
}

#[test]
fn test_band_gain_update_uses_last_applied_epsilon() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);

    dl.apply_band_gain_if_changed(0, GAIN_UPDATE_EPSILON_DB * 2.0);
    assert_eq!(dl.last_applied_gains[0], GAIN_UPDATE_EPSILON_DB * 2.0);

    dl.apply_band_gain_if_changed(0, GAIN_UPDATE_EPSILON_DB * 2.5);
    assert_eq!(dl.last_applied_gains[0], GAIN_UPDATE_EPSILON_DB * 2.0);

    dl.apply_band_gain_if_changed(0, GAIN_UPDATE_EPSILON_DB * 3.5);
    assert_eq!(dl.last_applied_gains[0], GAIN_UPDATE_EPSILON_DB * 3.5);
}

#[test]
fn test_band_gain_update_broadcasts_coefficients_to_channels() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.apply_band_gain_if_changed(0, 3.0);

    let left = dl.filters[0][0].coeffs;
    let right = dl.filters[1][0].coeffs;
    assert_coeffs_bit_equal(&left, &right);
}

#[test]
fn test_identity_bands_are_inactive_and_skipped() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-40.0);
    let mut buffer = vec![0.25; BLOCK_SIZE * 2];

    dl.process_validated(&mut buffer);

    assert!(dl.active_bands[0]);
    assert!(!dl.active_bands[3]);
    assert_eq!(dl.filters[0][3].state.z1, 0.0);
    assert_eq!(dl.filters[0][3].state.z2, 0.0);
    assert_eq!(dl.filters[1][3].state.z1, 0.0);
    assert_eq!(dl.filters[1][3].state.z2, 0.0);
}

#[test]
fn test_first_process_applies_band_activity_state() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-40.0);
    let mut buffer = vec![0.25; BLOCK_SIZE * 2];

    dl.process_validated(&mut buffer);

    assert!(dl.last_applied_gains.iter().all(|gain| gain.is_finite()));
    assert!(!dl.active_bands[3]);
    assert!(dl
        .active_bands
        .iter()
        .enumerate()
        .any(|(band, &active)| band != 3 && active));
}

#[test]
fn test_identity_path_applies_pregain_without_touching_filters() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);
    let input = vec![0.25, -0.5, 0.125, -0.25];
    let mut buffer = input.clone();

    dl.process_validated(&mut buffer);

    for (actual, original) in buffer.iter().zip(input.iter()) {
        assert!((actual - original * dl.pre_gain_linear).abs() < 1.0e-12);
    }
    assert!(dl.active_bands.iter().all(|&active| !active));
    assert!(dl
        .filters
        .iter()
        .flatten()
        .all(|filter| filter.state.z1 == 0.0 && filter.state.z2 == 0.0));
}

#[test]
fn test_strength_zero_lets_active_bands_decay_to_inactive() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-40.0);
    let mut buffer = vec![0.25; BLOCK_SIZE * 2];

    dl.process_validated(&mut buffer);
    assert!(dl.active_bands[0]);

    dl.set_strength(0.0);
    dl.process_validated(&mut buffer);
    assert!(
        dl.active_bands[0],
        "strength changes should not clear active filters before smoothing catches up"
    );

    for _ in 0..512 {
        dl.process_validated(&mut buffer);
    }

    assert!(dl.active_bands.iter().all(|&active| !active));
    assert!(dl.get_band_gains().iter().all(|gain| gain.abs() < 0.0001));
}

#[test]
fn test_biquad_peaking() {
    let mut filter = BiquadFilter::peaking(1000.0, 6.0, 1.0, 44100.0);

    // Process some samples
    let input = vec![0.5; 100];
    let mut output: Vec<f64> = Vec::new();

    for &sample in &input {
        output.push(filter.process(sample));
    }

    // Output should be boosted around the center frequency
    // At steady state, gain should be approximately 6 dB
    let steady_state = output.last().unwrap();
    assert!(steady_state > &0.5, "Peaking filter should boost");
}

#[test]
fn test_loudness_factor_calculation() {
    let mut dl = DynamicLoudness::new_validated(2, 44100.0);

    // At reference volume (-15 dB), factor should be 0
    dl.set_volume_db(-15.0);
    assert!((dl.loudness_factor() - 0.0).abs() < 0.01);

    // Below reference
    dl.set_volume_db(-25.0); // 10 dB below ref, transition is 25 dB
    assert!((dl.loudness_factor() - 0.4).abs() < 0.05);

    // Far below reference
    dl.set_volume_db(-50.0);
    assert!((dl.loudness_factor() - 1.0).abs() < 0.01);

    // Above reference
    dl.set_volume_db(-10.0);
    assert!((dl.loudness_factor() - 0.0).abs() < 0.01);
}

#[test]
fn test_strength_scaling() {
    let mut dl = DynamicLoudness::new_validated(2, 44100.0);
    dl.set_strength(0.5);
    dl.set_volume_db(-40.0); // Max compensation
    let mut buffer = vec![0.25; BLOCK_SIZE * 2];
    dl.process_validated(&mut buffer);

    // With 50% strength, max low shelf boost should be 6 dB (12 * 0.5)
    let gains = dl.get_band_gains();
    assert!(
        gains[0] > 0.0,
        "Expected smoother to start moving, got {}",
        gains[0]
    );
    assert!(
        gains[0] <= 6.0 + 0.1,
        "Expected gain to stay within target, got {}",
        gains[0]
    );
}

#[test]
fn test_process_no_crash() {
    let mut dl = DynamicLoudness::new_validated(2, 44100.0);
    dl.set_volume(0.1); // Low volume

    // Process some audio
    let mut buffer = vec![0.5; 1024];
    dl.process_validated(&mut buffer);

    // Should not crash or produce NaN/Inf
    for &sample in &buffer {
        assert!(sample.is_finite());
    }
}

#[test]
fn test_parameter_smoother() {
    let mut smoother = ParameterSmoother::new(50.0, 44100.0);

    smoother.set_target(10.0);

    // Should take some samples to reach target
    let mut current = 0.0_f64;
    for _ in 0..20000 {
        current = smoother.next_block(1);
    }

    // Should be close to target
    assert!((current - 10.0).abs() < 0.5);
}

#[test]
fn test_disabled_bypass() {
    let mut dl = DynamicLoudness::new_validated(2, 44100.0);
    dl.set_enabled(false);
    dl.set_volume(0.1);

    let input = vec![0.5; 100];
    let mut buffer = input.clone();
    dl.process_validated(&mut buffer);

    // When disabled, output should equal input
    for (i, o) in input.iter().zip(buffer.iter()) {
        assert!((i - o).abs() < 0.0001);
    }
}

#[test]
fn test_fixed_filter_banks_are_allocated_per_channel() {
    for channels in [1, 2, 6, 8] {
        let dl = DynamicLoudness::new_validated(channels, 48_000.0);
        assert_eq!(dl.filters.len(), channels);
        assert!(dl.filters.iter().all(|bank| bank.len() == LOUDNESS_BANDS_N));
    }
}

#[test]
fn test_reset_clears_all_filter_bank_state() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume(0.1);

    let mut buffer = vec![0.25; 256];
    dl.process_validated(&mut buffer);

    assert!(dl
        .filters
        .iter()
        .flatten()
        .any(|filter| filter.state.z1 != 0.0 || filter.state.z2 != 0.0));

    dl.reset();

    assert!(dl
        .filters
        .iter()
        .flatten()
        .all(|filter| filter.state.z1 == 0.0 && filter.state.z2 == 0.0));
}

#[test]
fn raw_dynamic_loudness_rejects_invalid_geometry_without_state_mutation() {
    assert!(matches!(
        DynamicLoudness::new(0, 48_000.0),
        Err(ProcessError::InvalidBlock(AudioBlockError::ZeroChannels))
    ));
    for invalid_rate in [0.0, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            DynamicLoudness::new(2, invalid_rate),
            Err(ProcessError::InvalidGeometry {
                processor: "DynamicLoudness",
                operation: "configure sample rate",
                ..
            })
        ));
    }

    let mut processor = DynamicLoudness::new(2, 48_000.0).unwrap();
    processor.set_volume_db(-35.0);
    let mut warm = [0.25; 128];
    processor.process(&mut warm, 2).unwrap();
    let state = dynamic_loudness_state(&processor);

    let mut zero_channels = [0.25; 4];
    let zero_channels_before = zero_channels;
    let mut incomplete = [0.25; 3];
    let incomplete_before = incomplete;
    let mut mismatch = [0.25; 4];
    let mismatch_before = mismatch;
    assert_no_alloc::assert_no_alloc(|| {
        assert_eq!(
            processor.process(&mut zero_channels, 0),
            Err(ProcessError::InvalidBlock(AudioBlockError::ZeroChannels))
        );
        assert_eq!(
            processor.process(&mut incomplete, 2),
            Err(ProcessError::InvalidBlock(
                AudioBlockError::IncompleteFrame {
                    samples: 3,
                    channels: 2,
                }
            ))
        );
        assert_eq!(
            processor.process(&mut mismatch, 1),
            Err(ProcessError::ChannelCountMismatch {
                processor: "DynamicLoudness",
                expected_channels: 2,
                actual_channels: 1,
            })
        );
        assert!(matches!(
            processor.set_sample_rate(0.0),
            Err(ProcessError::InvalidGeometry {
                processor: "DynamicLoudness",
                operation: "configure sample rate",
                ..
            })
        ));
    });

    assert_eq!(zero_channels, zero_channels_before);
    assert_eq!(incomplete, incomplete_before);
    assert_eq!(mismatch, mismatch_before);
    assert_eq!(dynamic_loudness_state(&processor), state);
}

#[test]
fn test_biquad_flushes_denormals_with_audio_thread_init() {
    crate::runtime::audio_thread_init();
    if !crate::runtime::audio_thread_float_mode_is_enabled() {
        return;
    }

    let mut filter = BiquadFilter::peaking(1000.0, 0.0, 1.0, 44100.0);
    let subnormal = f64::from_bits(1);
    filter.state.z1 = subnormal;
    filter.state.z2 = -subnormal;
    let _ = filter.process(0.0);
    assert_eq!(filter.state.z1, 0.0);
    assert_eq!(filter.state.z2, 0.0);
}

#[test]
fn test_biquad_sustained_subnormal_input_flushes_to_zero() {
    crate::runtime::audio_thread_init();
    if !crate::runtime::audio_thread_float_mode_is_enabled() {
        return;
    }

    let mut filter = BiquadFilter::peaking(1000.0, 6.0, 1.0, 44100.0);
    let subnormal = f64::from_bits(1);

    for _ in 0..1024 {
        assert_eq!(filter.process(subnormal), 0.0);
        assert_eq!(filter.process(-subnormal), 0.0);
    }

    assert_eq!(filter.state.z1, 0.0);
    assert_eq!(filter.state.z2, 0.0);
}

// ============================================================================
// D3: pre-gain trajectory continuity (2026-08-11 review)
// ============================================================================

/// Largest single-sample gain step, in dB, that any transition may take.
/// From the task requirement: "no path takes a >0.5 dB per-sample step".
const MAX_STEP_DB: f64 = 0.5;

/// Frames to run a transition out to full convergence.
///
/// One second at 48 kHz, i.e. ~20 time constants of the 50 ms smoother. The
/// exponential only *reaches* its target via the smoother's 0.0001 snap, which
/// takes ~8 tau from a 0.29 gap; 3 tau leaves it visibly short of unity.
const SETTLE_FRAMES: usize = 48_000;

/// Drive a stage that is in its identity path -- volume at the compensation
/// reference, so every band gain targets zero and no filter is active -- and
/// return the gain actually applied to each frame.
///
/// With the bands inactive the output is exactly `input * applied_pre_gain`, so
/// this reads the pre-gain trajectory directly without inverting any filter.
fn applied_pre_gain_trajectory(dl: &mut DynamicLoudness, frames: usize) -> Vec<f64> {
    const LEVEL: f64 = 0.5;
    let mut buffer = vec![LEVEL; frames * 2];
    dl.process_validated(&mut buffer);
    buffer.iter().step_by(2).map(|out| out / LEVEL).collect()
}

fn worst_step_db(trajectory: &[f64]) -> f64 {
    trajectory
        .windows(2)
        .map(|pair| (linear_to_db(pair[1]) - linear_to_db(pair[0])).abs())
        .fold(0.0_f64, f64::max)
}

/// A stage at the compensation reference is in steady state from its first
/// frame: the headroom is already inserted, so it must not fade in.
#[test]
fn pre_gain_is_settled_on_the_first_buffer() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);

    let trajectory = applied_pre_gain_trajectory(&mut dl, BLOCK_SIZE * 4);

    assert!(
        trajectory
            .iter()
            .all(|gain| (gain - dl.pre_gain_linear).abs() < 1.0e-12),
        "a freshly built stage faded the headroom in instead of starting settled"
    );
}

/// D3: strength to zero used to drop the -3 dB pre-gain in a single sample.
/// It now ramps out, and the stage only takes its bypass once the ramp is done.
#[test]
fn strength_to_zero_ramps_the_pre_gain_out_instead_of_dropping_it() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);

    let settled = applied_pre_gain_trajectory(&mut dl, BLOCK_SIZE);
    let start = *settled.last().unwrap();
    assert!((start - dl.pre_gain_linear).abs() < 1.0e-12);

    dl.set_strength(0.0);
    // 50 ms at 48 kHz is 2400 frames; give the ramp room to converge.
    let mut trajectory = vec![start];
    trajectory.extend(applied_pre_gain_trajectory(&mut dl, SETTLE_FRAMES));

    let worst = worst_step_db(&trajectory);
    assert!(
        worst <= MAX_STEP_DB,
        "strength->0 stepped {worst:.4} dB in one sample (limit {MAX_STEP_DB} dB); \
         before this fix the headroom vanished in a single sample"
    );
    // The step that used to be here was the whole pre-gain at once.
    let old_step_db = linear_to_db(1.0) - linear_to_db(dl.pre_gain_linear);
    assert!(
        worst < old_step_db * 0.1,
        "expected the ramp to be far gentler than the {old_step_db:.4} dB drop it replaced, \
         got {worst:.4} dB"
    );

    let end = *trajectory.last().unwrap();
    assert!(
        (end - 1.0).abs() < 1.0e-9,
        "pre-gain converged to {end}, not unity: a bypassed stage must not attenuate"
    );
}

/// The mirror image: strength back up from zero fades the headroom in.
#[test]
fn strength_from_zero_ramps_the_pre_gain_back_in() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);
    dl.set_strength(0.0);
    let drained = applied_pre_gain_trajectory(&mut dl, SETTLE_FRAMES);
    assert!((drained.last().unwrap() - 1.0).abs() < 1.0e-9);

    dl.set_strength(1.0);
    let mut trajectory = vec![1.0];
    trajectory.extend(applied_pre_gain_trajectory(&mut dl, SETTLE_FRAMES));

    let worst = worst_step_db(&trajectory);
    assert!(
        worst <= MAX_STEP_DB,
        "0->strength stepped {worst:.4} dB in one sample (limit {MAX_STEP_DB} dB)"
    );
    let end = *trajectory.last().unwrap();
    assert!(
        (end - dl.pre_gain_linear).abs() < 1.0e-9,
        "pre-gain converged to {end}, expected the configured {}",
        dl.pre_gain_linear
    );
}

/// Once the drain has finished the stage really is bypassed -- bit-exact
/// identity, not merely close -- so a zero-strength stage costs nothing and
/// colours nothing.
#[test]
fn zero_strength_bypass_is_bit_exact_once_the_ramp_has_settled() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);
    dl.set_strength(0.0);
    let _ = applied_pre_gain_trajectory(&mut dl, SETTLE_FRAMES);

    assert!(
        dl.can_bypass_for_zero_strength(),
        "bands never settled, so the bypass gate is still closed"
    );
    assert_eq!(
        dl.pre_gain_smoother.samples_remaining, 0,
        "pre-gain ramp never finished, so the stage cannot claim to be bypassed"
    );

    let input: Vec<f64> = (0..256).map(|i| ((i as f64) * 0.031).sin() * 0.4).collect();
    let mut buffer = input.clone();
    dl.process_validated(&mut buffer);
    assert_eq!(
        buffer, input,
        "a settled zero-strength stage must be bit-exact identity"
    );
}

/// Enabling fades the headroom in; disabling drops it at once and is
/// immediately transparent. The asymmetry is deliberate -- see `set_enabled`.
#[test]
fn enable_ramps_the_pre_gain_in_and_disable_is_immediately_transparent() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);
    let _ = applied_pre_gain_trajectory(&mut dl, BLOCK_SIZE);

    dl.set_enabled(false);
    let input: Vec<f64> = (0..256).map(|i| ((i as f64) * 0.017).sin() * 0.4).collect();
    let mut buffer = input.clone();
    dl.process_validated(&mut buffer);
    assert_eq!(
        buffer, input,
        "a disabled stage must be transparent on its very next buffer, with no ramp-out tail"
    );

    dl.set_enabled(true);
    let mut trajectory = vec![1.0];
    trajectory.extend(applied_pre_gain_trajectory(&mut dl, SETTLE_FRAMES));
    let worst = worst_step_db(&trajectory);
    assert!(
        worst <= MAX_STEP_DB,
        "enable stepped {worst:.4} dB in one sample (limit {MAX_STEP_DB} dB)"
    );
    assert!(
        (trajectory.last().unwrap() - dl.pre_gain_linear).abs() < 1.0e-9,
        "enable did not converge on the configured headroom"
    );
}

/// A live headroom edit is a level change like any other and rides the ramp.
#[test]
fn live_pre_gain_change_ramps_to_the_new_headroom() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);
    let settled = applied_pre_gain_trajectory(&mut dl, BLOCK_SIZE);

    dl.set_pre_gain_db(PRE_GAIN_DB_MIN);
    let mut trajectory = vec![*settled.last().unwrap()];
    trajectory.extend(applied_pre_gain_trajectory(&mut dl, SETTLE_FRAMES));

    let worst = worst_step_db(&trajectory);
    assert!(
        worst <= MAX_STEP_DB,
        "a -3 dB -> {PRE_GAIN_DB_MIN} dB edit stepped {worst:.4} dB in one sample \
         (limit {MAX_STEP_DB} dB)"
    );
    assert!(
        (trajectory.last().unwrap() - pre_gain_db_to_linear(PRE_GAIN_DB_MIN)).abs() < 1.0e-9,
        "live pre-gain edit did not converge on the new value"
    );
}

/// The ramp must not reintroduce the end-of-buffer zipper: one long buffer and
/// the same audio in irregular chunks have to land on identical state, which is
/// what `dsp-state-correctness.md` requires of any new smoothing.
#[test]
fn pre_gain_ramp_is_chunk_size_independent() {
    let make = || {
        let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
        dl.set_volume_db(-15.0);
        let mut warmup = vec![0.25; BLOCK_SIZE * 2];
        dl.process_validated(&mut warmup);
        dl.set_strength(0.0);
        dl
    };
    let frames = BLOCK_SIZE * 6;
    let input: Vec<f64> = (0..frames * 2)
        .map(|i| ((i as f64) * 0.011).sin() * 0.3)
        .collect();

    let mut whole = make();
    let mut whole_buffer = input.clone();
    whole.process_validated(&mut whole_buffer);

    let mut chunked = make();
    let mut chunked_buffer = input.clone();
    for start in (0..frames).step_by(BLOCK_SIZE) {
        let end = (start + BLOCK_SIZE).min(frames);
        chunked.process_validated(&mut chunked_buffer[start * 2..end * 2]);
    }

    assert_eq!(
        whole_buffer, chunked_buffer,
        "the pre-gain ramp is sensitive to buffer segmentation"
    );
    assert_eq!(
        dynamic_loudness_state(&whole),
        dynamic_loudness_state(&chunked)
    );
}

/// The ramp lives on the processing path, so it must not allocate.
#[test]
fn pre_gain_ramp_is_allocation_free() {
    let mut dl = DynamicLoudness::new_validated(2, 48_000.0);
    dl.set_volume_db(-15.0);
    let mut buffer = vec![0.25; BLOCK_SIZE * 2];
    dl.process_validated(&mut buffer);
    dl.set_strength(0.0);

    assert_no_alloc::assert_no_alloc(|| {
        for _ in 0..64 {
            dl.process_validated(&mut buffer);
        }
    });
}

#[test]
fn active_mask_path_matches_scalar_recurrence_bit_exactly() {
    let make = || {
        let mut processor = DynamicLoudness::new_validated(2, 48_000.0);
        processor.set_strength(0.82);
        processor.set_volume_db(-40.0);
        processor.set_pre_gain_db(-1.5);
        processor
    };
    let mut optimized = make();
    let mut reference = make();

    let mut max_output_error: f64 = 0.0;
    for block in 0..64 {
        if block == 20 {
            optimized.set_volume_db(0.0);
            reference.set_volume_db(0.0);
        } else if block == 36 {
            optimized.set_volume_db(-40.0);
            reference.set_volume_db(-40.0);
        } else if block == 48 {
            optimized.set_strength(0.35);
            reference.set_strength(0.35);
        }

        let frames = [64, 128, 257][block % 3];
        let mut optimized_buffer: Vec<f64> = (0..frames * 2)
            .map(|index| {
                let phase = (block * frames * 2 + index) as f64;
                0.31 * (phase * 0.019).sin() + 0.07 * (phase * 0.137).cos()
            })
            .collect();
        let mut reference_buffer = optimized_buffer.clone();

        optimized.process_validated(&mut optimized_buffer);
        process_with_reference_kernel(&mut reference, &mut reference_buffer);

        for (&actual, &expected) in optimized_buffer.iter().zip(&reference_buffer) {
            max_output_error = max_output_error.max((actual - expected).abs());
        }
    }

    assert_eq!(
        max_output_error, 0.0,
        "max_output_error={max_output_error:.3e}"
    );
    assert_eq!(
        dynamic_loudness_state(&optimized),
        dynamic_loudness_state(&reference)
    );
    assert_eq!(optimized.active_bands, reference.active_bands);
    assert_eq!(
        optimized.last_applied_gains.map(f64::to_bits),
        reference.last_applied_gains.map(f64::to_bits)
    );
    assert_eq!(
        optimized
            .smoothers
            .iter()
            .map(|s| s.current.to_bits())
            .collect::<Vec<_>>(),
        reference
            .smoothers
            .iter()
            .map(|s| s.current.to_bits())
            .collect::<Vec<_>>()
    );

    for filter in optimized.filters.iter_mut().flatten() {
        filter.reset();
    }
    for filter in reference.filters.iter_mut().flatten() {
        filter.reset();
    }

    let mut exceptional = [-0.0, 0.25, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -0.4];
    let mut exceptional_reference = exceptional;
    optimized.process_validated(&mut exceptional);
    process_with_reference_kernel(&mut reference, &mut exceptional_reference);
    for (&actual, &expected) in exceptional.iter().zip(&exceptional_reference) {
        assert_eq!(actual.is_nan(), expected.is_nan());
        assert_eq!(actual.is_infinite(), expected.is_infinite());
        if actual.is_finite() && expected.is_finite() {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }

    optimized.reset();
    reference.reset();
    let mut after_reset = vec![0.23; BLOCK_SIZE * 2];
    let mut after_reset_reference = after_reset.clone();
    optimized.process_validated(&mut after_reset);
    process_with_reference_kernel(&mut reference, &mut after_reset_reference);
    assert_eq!(after_reset, after_reset_reference);
}

#[test]
fn active_mask_path_matches_original_for_mono_and_multichannel() {
    for channels in [1, 6] {
        let make = || {
            let mut processor = DynamicLoudness::new_validated(channels, 48_000.0);
            processor.set_strength(0.76);
            processor.set_volume_db(-40.0);
            processor
        };
        let mut optimized = make();
        let mut reference = make();

        for block in 0..40 {
            if block == 14 {
                optimized.set_volume_db(-6.0);
                reference.set_volume_db(-6.0);
            } else if block == 26 {
                optimized.set_volume_db(-40.0);
                reference.set_volume_db(-40.0);
            }

            let frames = 128;
            let mut optimized_buffer: Vec<f64> = (0..frames * channels)
                .map(|index| {
                    let phase = (block * frames * channels + index) as f64;
                    0.28 * (phase * 0.017).sin() + 0.09 * (phase * 0.113).cos()
                })
                .collect();
            let mut reference_buffer = optimized_buffer.clone();
            optimized.process_validated(&mut optimized_buffer);
            process_with_reference_kernel(&mut reference, &mut reference_buffer);

            assert_eq!(
                optimized_buffer, reference_buffer,
                "channels={channels}, block={block}"
            );
            assert_eq!(
                dynamic_loudness_state(&optimized),
                dynamic_loudness_state(&reference),
                "channels={channels}, block={block}"
            );
        }
    }
}
