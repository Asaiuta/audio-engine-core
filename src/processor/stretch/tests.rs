use super::*;

#[test]
fn supports_mono_and_stereo_at_the_admitted_rates() {
    for sample_rate_hz in SUPPORTED_SAMPLE_RATES {
        for channels in [1, 2] {
            let processor = StretchProcessor::new(sample_rate_hz, channels).unwrap();
            assert_eq!(
                processor.input_capacity_frames(),
                processor.core.input_capacity()
            );
            assert_eq!(
                processor.output_capacity_frames(),
                processor.core.output_capacity()
            );
            assert!(processor.adapter_bytes() > 0);
            assert!(processor.kernel_buffer_bytes() > 0);
        }
    }
}

#[test]
fn rejects_unsupported_geometry_with_typed_errors() {
    for sample_rate_hz in [0, 44_099, 88_200, 192_000] {
        assert!(matches!(
            StretchProcessor::new(sample_rate_hz, 2),
            Err(StretchError::UnsupportedSampleRate {
                sample_rate_hz: rejected
            }) if rejected == sample_rate_hz
        ));
    }

    for channels in [0, 3, usize::MAX] {
        assert!(matches!(
            StretchProcessor::new(48_000, channels),
            Err(StretchError::UnsupportedChannelCount { channels: rejected })
                if rejected == channels
        ));
    }
}

#[test]
fn ratio_limits_are_finite_and_typed() {
    let mut processor = StretchProcessor::new(48_000, 2).unwrap();

    for speed in [f32::NAN, f32::INFINITY, 0.49, 2.01] {
        assert!(matches!(
            processor.set_ratio(speed, 1.0),
            Err(StretchError::InvalidSpeedRatio)
        ));
    }
    for pitch_ratio in [f32::NAN, f32::NEG_INFINITY, 0.49, 2.01] {
        assert!(matches!(
            processor.set_ratio(1.0, pitch_ratio),
            Err(StretchError::InvalidPitchRatio)
        ));
    }

    let (achieved_speed, achieved_pitch) = processor.set_ratio(1.25, 0.75).unwrap();
    assert!((achieved_speed - 1.25).abs() < 0.01);
    assert!((achieved_pitch - 0.75).abs() < 0.01);
    assert!((processor.achieved_speed() - f64::from(achieved_speed)).abs() < 1.0e-6);
}

#[test]
fn startup_and_steady_cycles_copy_only_produced_output() {
    let mut processor = StretchProcessor::new(48_000, 2).unwrap();
    processor.set_ratio(1.25, 1.0).unwrap();

    let prefill_samples = processor.prefill_frames() * 2;
    let startup_input = vec![0.125; prefill_samples];
    let startup = processor.prefill(&startup_input).unwrap();
    assert!(startup.frames <= processor.output_capacity_frames());
    assert!(startup.max_step_ns > 0);

    let demand = processor.demand().unwrap();
    let input = vec![0.25; demand * 2];
    let cycle = processor.process(&input).unwrap();
    assert!(cycle.frames > 0);
    assert!(cycle.frames <= processor.output_capacity_frames());
    assert!(cycle.max_step_ns > 0);

    let mut output = vec![0.0; cycle.frames * 2];
    processor
        .copy_output_frames(0, cycle.frames, &mut output)
        .unwrap();
    assert!(output.iter().all(|sample| sample.is_finite()));

    assert!(matches!(
        processor.copy_output_frames(cycle.frames, 1, &mut [0.0; 2]),
        Err(StretchError::InvalidOutputRange { .. })
    ));
    assert!(matches!(
        processor.copy_output_frames(0, 1, &mut [0.0]),
        Err(StretchError::InvalidOutputLength {
            expected_samples: 2,
            actual_samples: 1
        })
    ));
}

#[test]
fn cycle_input_must_match_the_exact_demand() {
    let mut processor = StretchProcessor::new(44_100, 1).unwrap();
    processor.set_ratio(1.0, 1.0).unwrap();
    let demand = processor.demand().unwrap();
    let incorrect_input = vec![0.0; demand.saturating_sub(1)];

    assert!(matches!(
        processor.process(&incorrect_input),
        Err(StretchError::InvalidInputLength {
            expected_samples,
            actual_samples
        }) if expected_samples == demand && actual_samples == demand.saturating_sub(1)
    ));
}

#[test]
fn steady_cycle_and_output_copy_do_not_allocate() {
    let mut processor = StretchProcessor::new(48_000, 2).unwrap();
    processor.set_ratio(1.0, 1.0).unwrap();

    let startup_input = vec![0.0; processor.prefill_frames() * 2];
    processor.prefill(&startup_input).unwrap();

    let input = vec![0.125; processor.demand().unwrap() * 2];
    let mut output = vec![0.0; processor.output_capacity_frames() * 2];
    assert_no_alloc::assert_no_alloc(|| {
        let cycle = processor.process(&input).unwrap();
        processor
            .copy_output_frames(0, cycle.frames, &mut output[..cycle.frames * 2])
            .unwrap();
    });
}

#[test]
fn a_fresh_processor_starts_from_silent_state() {
    let mut previous = StretchProcessor::new(48_000, 1).unwrap();
    previous.set_ratio(1.0, 1.0).unwrap();
    let frequency = 440.0;
    let sample =
        |frame: usize| (std::f64::consts::TAU * frequency * frame as f64 / 48_000.0).sin() * 0.25;
    let startup_input: Vec<_> = (0..previous.prefill_frames()).map(sample).collect();
    previous.prefill(&startup_input).unwrap();
    let mut cursor = startup_input.len();
    for _ in 0..8 {
        let demand = previous.demand().unwrap();
        let input: Vec<_> = (cursor..cursor + demand).map(sample).collect();
        previous.process(&input).unwrap();
        cursor += demand;
    }

    let mut processor = StretchProcessor::new(48_000, 1).unwrap();
    processor.set_ratio(1.0, 1.0).unwrap();
    let silent_startup_input = vec![0.0; processor.prefill_frames()];
    let startup = processor.prefill(&silent_startup_input).unwrap();
    assert!(startup.frames <= processor.output_capacity_frames());
    let demand = processor.demand().unwrap();
    let input = vec![0.0; demand];
    let cycle = processor.process(&input).unwrap();

    let mut output = vec![0.0; cycle.frames];
    processor
        .copy_output_frames(0, cycle.frames, &mut output[..cycle.frames])
        .unwrap();
    assert!(output.iter().all(|sample| sample.abs() <= 1.0e-6));
}
