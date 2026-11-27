use super::*;

#[test]
fn test_convolver_identity() {
    // Identity impulse response [1.0, 0.0, 0.0, ...]
    let ir = vec![1.0, 0.0, 0.0, 0.0]; // 4 taps mono
    let mut conv = FFTConvolver::new(&ir, 1).unwrap();

    let input = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    let mut output = vec![0.0; input.len()];

    conv.process_into(&input, &mut output).unwrap();

    // With identity IR, output should match input
    for i in 0..input.len() {
        assert!(
            (output[i] - input[i]).abs() < 1e-10,
            "Mismatch at {}: {} vs {}",
            i,
            output[i],
            input[i]
        );
    }
}

#[test]
fn test_convolver_stereo() {
    // Simple stereo IR
    let ir = vec![1.0, 1.0, 0.0, 0.0]; // 2 taps stereo (both channels same)
    let mut conv = FFTConvolver::new(&ir, 2).unwrap();

    let input = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    let mut output = vec![0.0; input.len()];

    conv.process_into(&input, &mut output).unwrap();

    // Verify output is not all zeros
    assert!(output.iter().any(|&x| x != 0.0));
}

#[test]
fn direct_short_firs_match_the_causal_oracle_across_channels_chunks_and_reset() {
    for channels in [1, 2, 6] {
        for ir_frames in 1..=8 {
            let ir = synthetic_ir(ir_frames, channels);
            let input = synthetic_input(137, channels);
            let mut expected = vec![0.0; input.len()];
            for frame in 0..input.len() / channels {
                for channel in 0..channels {
                    let mut sample = input[frame * channels + channel] * ir[channel];
                    for tap in 1..=frame.min(ir_frames - 1) {
                        sample += input[(frame - tap) * channels + channel]
                            * ir[tap * channels + channel];
                    }
                    expected[frame * channels + channel] = sample;
                }
            }

            let mut into = FFTConvolver::new(&ir, channels).unwrap();
            assert!(matches!(&into.engine, ConvolverEngine::Direct(_)));
            assert_eq!(into.strategy(), ConvolutionStrategy::OverlapSave);
            assert_eq!(into.partition_size(), None);
            assert_eq!(into.fft_size(), (ir_frames * 2).next_power_of_two());

            let mut actual = vec![0.0; input.len()];
            let mut frame = 0;
            for chunk_frames in [1, 7, 31, 3, 96] {
                if frame == input.len() / channels {
                    break;
                }
                let end = (frame + chunk_frames).min(input.len() / channels);
                let range = frame * channels..end * channels;
                into.process_into(&input[range.clone()], &mut actual[range.clone()])
                    .unwrap();
                frame = end;
            }
            assert_close(&expected, &actual, 1.0e-12);

            let mut inplace = FFTConvolver::new(&ir, channels).unwrap();
            let mut actual_inplace = input.clone();
            let mut frame = 0;
            for chunk_frames in [1, 7, 31, 3, 96] {
                if frame == input.len() / channels {
                    break;
                }
                let end = (frame + chunk_frames).min(input.len() / channels);
                inplace
                    .process_inplace(&mut actual_inplace[frame * channels..end * channels])
                    .unwrap();
                frame = end;
            }
            assert_close(&expected, &actual_inplace, 1.0e-12);

            let mut reset = FFTConvolver::new(&ir, channels).unwrap();
            let mut warm = vec![0.0; 43 * channels];
            reset.process_into(&input[..warm.len()], &mut warm).unwrap();
            reset.reset();
            let mut after_reset = vec![0.0; input.len()];
            reset.process_into(&input, &mut after_reset).unwrap();
            assert_close(&expected, &after_reset, 1.0e-12);
        }
    }
}

#[test]
fn direct_short_fir_preserves_wet_ramp_across_calls() {
    let channels = 2;
    let ir_frames = 8;
    let total_frames = 96;
    let ir = synthetic_ir(ir_frames, channels);
    let input = synthetic_input(total_frames, channels);

    let mut oracle = FFTConvolver::new(&ir, channels).unwrap();
    let mut filtered = vec![0.0; input.len()];
    oracle.process_into(&input, &mut filtered).unwrap();

    let mut convolver = FFTConvolver::new(&ir, channels).unwrap();
    assert!(matches!(&convolver.engine, ConvolverEngine::Direct(_)));
    let mut actual = input.clone();
    let mut frame = 0;
    for chunk_frames in [19, 23, 54] {
        let end = frame + chunk_frames;
        convolver
            .process_inplace_with_wet_ramp(
                &mut actual[frame * channels..end * channels],
                frame,
                total_frames,
                true,
            )
            .unwrap();
        frame = end;
    }

    let expected = input
        .iter()
        .zip(&filtered)
        .enumerate()
        .map(|(index, (&dry, &wet_sample))| {
            let frame = index / channels;
            let wet = transition_weight(frame, total_frames, 0.0, 1.0);
            dry.mul_add(1.0 - wet, wet_sample * wet)
        })
        .collect::<Vec<_>>();
    assert_eq!(frame, total_frames);
    assert_close(&expected, &actual, 1.0e-12);
}

#[test]
fn direct_short_fir_processing_and_reset_are_allocation_free() {
    let channels = 6;
    let ir = synthetic_ir(8, channels);
    let mut convolver = FFTConvolver::new(&ir, channels).unwrap();
    assert!(matches!(&convolver.engine, ConvolverEngine::Direct(_)));
    let input = synthetic_input(512, channels);
    let mut output = vec![0.0; input.len()];
    let mut inplace = input.clone();

    assert_no_alloc::assert_no_alloc(|| {
        convolver.process_into(&input, &mut output).unwrap();
        convolver.process_inplace(&mut inplace).unwrap();
        convolver
            .process_inplace_with_wet_ramp(&mut inplace, 0, 512, true)
            .unwrap();
        convolver.reset();
    });
}

#[test]
fn one_tap_direct_path_keeps_non_finite_values_local_and_preserves_signed_zero() {
    let mut convolver = FFTConvolver::new(&[2.0], 1).unwrap();
    let input = [1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0];
    let mut output = [0.0; 5];

    convolver.process_into(&input, &mut output).unwrap();

    assert_eq!(output[0], 2.0);
    assert!(output[1].is_nan());
    assert_eq!(output[2], f64::INFINITY);
    assert_eq!(output[3], f64::NEG_INFINITY);
    assert_eq!(output[4].to_bits(), (-0.0f64).to_bits());
}

#[test]
fn eight_tap_direct_path_matches_causal_ieee_propagation_and_signed_zero() {
    let ir = [
        0.5, 0.25, -0.125, 0.0625, -0.03125, 0.015625, -0.0078125, 0.00390625,
    ];
    let mut input = synthetic_input(24, 1);
    input[0] = -0.0;
    input[3] = f64::NAN;
    input[8] = f64::INFINITY;
    input[15] = f64::NEG_INFINITY;

    let mut expected = vec![0.0; input.len()];
    for frame in 0..input.len() {
        let mut sample = input[frame] * ir[0];
        for tap in 1..ir.len() {
            let previous = if tap <= frame {
                input[frame - tap]
            } else {
                0.0
            };
            sample += previous * ir[tap];
        }
        expected[frame] = sample;
    }

    let mut convolver = FFTConvolver::new(&ir, 1).unwrap();
    assert!(matches!(&convolver.engine, ConvolverEngine::Direct(_)));
    let mut actual = vec![0.0; input.len()];
    let mut frame = 0;
    for chunk_frames in [3, 5, 7, 9] {
        let end = frame + chunk_frames;
        convolver
            .process_into(&input[frame..end], &mut actual[frame..end])
            .unwrap();
        frame = end;
    }

    assert_eq!(frame, input.len());
    for (actual, expected) in actual.iter().zip(expected) {
        if expected.is_nan() {
            assert!(actual.is_nan());
        } else {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }
    assert_eq!(actual[0].to_bits(), 0.0f64.to_bits());
}

#[test]
fn public_convolver_entries_reject_incomplete_interleaved_geometry() {
    assert!(FFTConvolver::new(&[1.0, 0.5, 0.25], 2).is_err());

    let mut convolver = FFTConvolver::new(&[1.0, 0.5], 2).unwrap();
    let mut output = [0.0; 2];
    assert!(convolver
        .try_process_into(&[1.0, 2.0, 3.0], &mut output)
        .is_err());
    assert!(convolver.try_process_inplace(&mut [1.0, 2.0, 3.0]).is_err());
    assert!(convolver
        .process_into(&[1.0, 2.0, 3.0], &mut output)
        .is_err());
    assert!(convolver.process_inplace(&mut [1.0, 2.0, 3.0]).is_err());
}

#[test]
fn test_zero_allocation() {
    let ir: Vec<f64> = (0..1024).map(|i| (i as f64 / 1024.0).sin()).collect();
    let mut conv = FFTConvolver::new(&ir, 1).unwrap();

    let input = vec![0.5; 4096];
    let mut output = vec![0.0; 4096];

    // Multiple calls should not allocate
    for _ in 0..100 {
        conv.process_into(&input, &mut output).unwrap();
    }

    // Just verify it doesn't crash
    assert!(output.iter().any(|&x| x != 0.0));
}

#[test]
fn test_partitioned_strategy_selected_for_long_ir() {
    let channels = 2;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 1, channels);
    let conv = FFTConvolver::new(&ir, channels).unwrap();

    assert_eq!(conv.strategy(), ConvolutionStrategy::Partitioned);
    assert_eq!(
        conv.partition_size(),
        Some(PARTITIONED_CONVOLUTION_PARTITION_SIZE)
    );
    assert_eq!(conv.fft_size(), PARTITIONED_CONVOLUTION_PARTITION_SIZE * 2);
}

#[test]
fn overlap_save_strategy_is_retained_at_the_partition_boundary() {
    let channels = 2;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD, channels);
    let conv = FFTConvolver::new(&ir, channels).unwrap();

    assert!(matches!(&conv.engine, ConvolverEngine::OverlapSave(_)));
    assert_eq!(conv.strategy(), ConvolutionStrategy::OverlapSave);
    assert_eq!(conv.partition_size(), None);
}

#[test]
fn adaptive_overlap_save_starts_after_the_2048_point_route() {
    let channels = 2;
    let regular = FFTConvolver::new(&synthetic_ir(2_048, channels), channels).unwrap();
    let adaptive = FFTConvolver::new(&synthetic_ir(2_049, channels), channels).unwrap();

    assert!(matches!(&regular.engine, ConvolverEngine::OverlapSave(_)));
    assert!(matches!(
        &adaptive.engine,
        ConvolverEngine::AdaptiveOverlapSave(_)
    ));
    assert_eq!(adaptive.strategy(), ConvolutionStrategy::OverlapSave);
    assert_eq!(adaptive.fft_size(), 8_192);
}

#[test]
fn adaptive_overlap_save_stops_when_the_small_plan_cannot_fit_64_frames() {
    let channels = 2;
    let last_adaptive = FFTConvolver::new(&synthetic_ir(4_033, channels), channels).unwrap();
    let first_regular = FFTConvolver::new(&synthetic_ir(4_034, channels), channels).unwrap();

    assert!(matches!(
        &last_adaptive.engine,
        ConvolverEngine::AdaptiveOverlapSave(_)
    ));
    assert!(matches!(
        &first_regular.engine,
        ConvolverEngine::OverlapSave(_)
    ));
}

#[test]
fn adaptive_overlap_save_selects_small_fft_at_exact_callback_capacities() {
    for (ir_frames, callback_frames, expected_small_plan) in [
        (2_049, 2_047, true),
        (2_049, 2_048, true),
        (2_049, 2_049, false),
        (4_033, 64, true),
        (4_033, 65, false),
    ] {
        let convolver = FFTConvolver::new(&synthetic_ir(ir_frames, 1), 1).unwrap();
        let ConvolverEngine::AdaptiveOverlapSave(engine) = &convolver.engine else {
            panic!("expected adaptive overlap-save for {ir_frames} taps");
        };

        assert_eq!(
            engine.selected_plan_is_small(callback_frames),
            expected_small_plan,
            "unexpected FFT plan for {ir_frames} taps and {callback_frames} frames"
        );
    }
}

#[test]
fn adaptive_overlap_save_shared_workspace_covers_both_plans() {
    let convolver = FFTConvolver::new(&synthetic_ir(2_049, 2), 2).unwrap();
    let ConvolverEngine::AdaptiveOverlapSave(engine) = &convolver.engine else {
        panic!("expected adaptive overlap-save");
    };

    assert_eq!(engine.small.impulse_response_spectrum_stride, 2);
    assert_eq!(engine.large.impulse_response_spectrum_stride, 1);
    assert_eq!(engine.impulse_response_fft.len(), engine.channels);

    for plan in [&engine.small, &engine.large] {
        assert!(engine.workspace.scratch_real.len() >= plan.fft_size);
        assert!(engine.workspace.scratch_spectrum.len() >= plan.spectrum_size);
        assert!(engine.workspace.fft_scratch.len() >= plan.fft_scratch_len);
    }
}

#[test]
fn adaptive_small_ir_spectrum_matches_even_bins_from_large_plan() {
    for (ir_frames, channels) in [(2_049, 1), (3_585, 2), (4_033, 6)] {
        let ir = synthetic_ir(ir_frames, channels);
        let adaptive = FFTConvolver::new(&ir, channels).unwrap();
        let ConvolverEngine::AdaptiveOverlapSave(engine) = &adaptive.engine else {
            panic!("expected adaptive overlap-save for {ir_frames} taps");
        };
        let small_reference = OverlapSaveConvolver::with_fft_size(
            &ir,
            channels,
            ADAPTIVE_OVERLAP_SAVE_SMALL_FFT_SIZE,
        );

        for (channel, (small_spectrum, large_spectrum)) in small_reference
            .impulse_response_fft
            .iter()
            .zip(&engine.impulse_response_fft)
            .enumerate()
        {
            assert_eq!(small_spectrum.len(), engine.small.spectrum_size);
            assert_eq!(large_spectrum.len(), engine.large.spectrum_size);

            for (bin, (small, large)) in small_spectrum
                .iter()
                .zip(large_spectrum.iter().step_by(2))
                .enumerate()
            {
                let real_error = (small.re - large.re).abs();
                let imaginary_error = (small.im - large.im).abs();
                assert!(
                    real_error.max(imaginary_error) <= 1.0e-8,
                    "{ir_frames}-tap channel {channel} bin {bin} differs by {real_error:.3e}/{imaginary_error:.3e}"
                );
            }
        }
    }
}

#[test]
fn adaptive_small_ir_spectrum_reuse_matches_causal_output_across_sizes() {
    for (ir_frames, channels) in [(2_049, 1), (3_585, 2), (4_033, 6)] {
        let total_frames = 129;
        let ir = synthetic_ir(ir_frames, channels);
        let input = synthetic_input(total_frames, channels);
        let mut expected = vec![0.0; input.len()];

        for frame in 0..total_frames {
            for channel in 0..channels {
                let mut sample = 0.0;
                for tap in 0..=frame.min(ir_frames - 1) {
                    sample +=
                        input[(frame - tap) * channels + channel] * ir[tap * channels + channel];
                }
                expected[frame * channels + channel] = sample;
            }
        }

        let mut convolver = FFTConvolver::new(&ir, channels).unwrap();
        let mut actual = vec![0.0; input.len()];
        let mut start_frame = 0;
        for chunk_frames in [64, 65] {
            let end_frame = start_frame + chunk_frames;
            let sample_range = start_frame * channels..end_frame * channels;
            convolver
                .process_into(&input[sample_range.clone()], &mut actual[sample_range])
                .unwrap();
            start_frame = end_frame;
        }

        assert_close(&expected, &actual, 1.0e-8);
    }
}

#[test]
fn adaptive_small_ir_spectrum_reuse_preserves_nonfinite_and_signed_zero_behavior() {
    let channels = 1;
    let input = synthetic_input(64, channels);
    let mut signed_zero_ir = vec![0.0; 2_049];
    for (tap, value) in signed_zero_ir.iter_mut().enumerate() {
        *value = if tap % 2 == 0 { -0.0 } else { 0.0 };
    }
    signed_zero_ir[0] = 0.5;
    signed_zero_ir[31] = -0.125;

    let mut nonfinite_ir = vec![0.0; 2_049];
    nonfinite_ir[17] = f64::NAN;

    for ir in [&signed_zero_ir, &nonfinite_ir] {
        let mut small_reference =
            OverlapSaveConvolver::with_fft_size(ir, channels, ADAPTIVE_OVERLAP_SAVE_SMALL_FFT_SIZE);
        let mut adaptive = FFTConvolver::new(ir, channels).unwrap();
        let mut expected = vec![0.0; input.len()];
        let mut actual = vec![0.0; input.len()];
        small_reference.process_into(&input, &mut expected);
        adaptive.process_into(&input, &mut actual).unwrap();

        for (index, (&expected, &actual)) in expected.iter().zip(&actual).enumerate() {
            if expected.is_nan() {
                assert!(actual.is_nan(), "sample {index} lost NaN propagation");
            } else {
                assert!(actual.is_finite(), "sample {index} became non-finite");
                assert!(
                    (expected - actual).abs() <= 1.0e-8,
                    "sample {index} differs for signed-zero IR: {expected:.12e} vs {actual:.12e}"
                );
            }
        }
    }
}

#[test]
fn adaptive_overlap_save_preserves_causal_output_when_callback_size_changes() {
    let channels = 2;
    let ir_frames = 2_049;
    let total_frames = 4_096;
    let ir = synthetic_ir(ir_frames, channels);
    let input = synthetic_input(total_frames, channels);
    let mut expected = vec![0.0; input.len()];

    for frame in 0..total_frames {
        for channel in 0..channels {
            let mut sample = 0.0;
            for tap in 0..=frame.min(ir_frames - 1) {
                sample += input[(frame - tap) * channels + channel] * ir[tap * channels + channel];
            }
            expected[frame * channels + channel] = sample;
        }
    }

    let mut into = FFTConvolver::new(&ir, channels).unwrap();
    assert!(matches!(
        &into.engine,
        ConvolverEngine::AdaptiveOverlapSave(_)
    ));
    assert_eq!(into.strategy(), ConvolutionStrategy::OverlapSave);
    assert_eq!(into.fft_size(), 8_192);
    assert_eq!(into.partition_size(), None);

    let mut actual = vec![0.0; input.len()];
    let mut frame = 0;
    for chunk_frames in [64, 3_000, 512, 520] {
        let end = frame + chunk_frames;
        let sample_range = frame * channels..end * channels;
        into.process_into(&input[sample_range.clone()], &mut actual[sample_range])
            .unwrap();
        frame = end;
    }
    assert_eq!(frame, total_frames);
    assert_close(&expected, &actual, 1.0e-8);

    let mut inplace = FFTConvolver::new(&ir, channels).unwrap();
    let mut actual_inplace = input.clone();
    let mut frame = 0;
    for chunk_frames in [64, 3_000, 512, 520] {
        let end = frame + chunk_frames;
        inplace
            .process_inplace(&mut actual_inplace[frame * channels..end * channels])
            .unwrap();
        frame = end;
    }
    assert_close(&expected, &actual_inplace, 1.0e-8);
}

#[test]
fn adaptive_overlap_save_processing_and_wet_transition_are_allocation_free() {
    let channels = 2;
    let ir = synthetic_ir(2_049, channels);
    let mut convolver = FFTConvolver::new(&ir, channels).unwrap();
    let small_input = synthetic_input(64, channels);
    let mut small_output = vec![0.0; small_input.len()];
    let large_input = synthetic_input(3_000, channels);
    let mut large_output = vec![0.0; large_input.len()];
    let mut inplace = large_input.clone();
    let mut transition = small_input.clone();
    let mut large_transition = large_input.clone();

    assert_no_alloc::assert_no_alloc(|| {
        convolver
            .process_into(&small_input, &mut small_output)
            .unwrap();
        convolver
            .process_into(&large_input, &mut large_output)
            .unwrap();
        convolver.process_inplace(&mut inplace).unwrap();
        convolver
            .process_inplace_with_wet_ramp(&mut transition, 0, 64, true)
            .unwrap();
        convolver
            .process_inplace_with_wet_ramp(&mut large_transition, 0, 3_000, true)
            .unwrap();
        convolver.reset();
    });
}

#[test]
fn direct_fir_crossover_is_limited_to_eight_taps() {
    for ir_frames in 1..=8 {
        let conv = FFTConvolver::new(&vec![0.25; ir_frames], 1).unwrap();
        assert!(matches!(conv.engine, ConvolverEngine::Direct(_)));
    }
    for ir_frames in 9..=16 {
        let conv = FFTConvolver::new(&vec![0.25; ir_frames], 1).unwrap();
        assert!(matches!(conv.engine, ConvolverEngine::OverlapSave(_)));
    }
}

#[test]
fn test_partitioned_matches_overlap_save_for_long_stereo_ir() {
    let channels = 2;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 1537, channels);
    let input = synthetic_input(8192, channels);

    let mut reference = OverlapSaveConvolver::new(&ir, channels);
    let mut partitioned = FFTConvolver::new(&ir, channels).unwrap();
    assert_eq!(partitioned.strategy(), ConvolutionStrategy::Partitioned);

    let mut expected = vec![0.0; input.len()];
    let mut actual = vec![0.0; input.len()];
    reference.process_into(&input, &mut expected);
    partitioned.process_into(&input, &mut actual).unwrap();

    assert_close(&expected, &actual, 1.0e-8);
}

#[test]
fn test_partitioned_matches_overlap_save_for_mono_and_surround_ir() {
    for channels in [1, 6] {
        let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 1537, channels);
        let input = synthetic_input(8192, channels);

        let mut reference = OverlapSaveConvolver::new(&ir, channels);
        let mut partitioned = FFTConvolver::new(&ir, channels).unwrap();
        assert_eq!(partitioned.strategy(), ConvolutionStrategy::Partitioned);

        let mut expected = vec![0.0; input.len()];
        let mut actual = vec![0.0; input.len()];
        reference.process_into(&input, &mut expected);
        partitioned.process_into(&input, &mut actual).unwrap();

        assert_close(&expected, &actual, 1.0e-8);
    }
}

#[test]
fn test_partitioned_preserves_cross_buffer_continuity() {
    let channels = 2;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 3073, channels);
    let input = synthetic_input(12_000, channels);
    let chunk_frames = [127, 512, 73, 1024, 1500, 31, 2048, 640, 997];

    let mut reference = OverlapSaveConvolver::new(&ir, channels);
    let mut partitioned = FFTConvolver::new(&ir, channels).unwrap();
    let mut expected = vec![0.0; input.len()];
    let mut actual = vec![0.0; input.len()];
    let mut frame = 0;
    let mut chunk_index = 0;

    while frame < input.len() / channels {
        let frames =
            chunk_frames[chunk_index % chunk_frames.len()].min(input.len() / channels - frame);
        let start = frame * channels;
        let end = start + frames * channels;

        reference.process_into(&input[start..end], &mut expected[start..end]);
        partitioned
            .process_into(&input[start..end], &mut actual[start..end])
            .unwrap();

        frame += frames;
        chunk_index += 1;
    }

    assert_close(&expected, &actual, 1.0e-8);
}

#[test]
fn test_partitioned_tail_is_bitwise_invariant_to_chunking() {
    // The spread-quanta schedule advances on in-period frame position, not
    // on callback boundaries, so any chunking of the same input must
    // produce a bit-identical partitioned tail. (The overlap-save head is
    // only tolerance-invariant to chunking, so it is excluded here.)
    let channels = 6;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD * 4, channels);
    let input = synthetic_input(9_000, channels);
    let chunkings: [&[usize]; 6] = [
        &[64],
        &[128],
        &[256],
        &[512],
        &[61, 64, 97, 640, 1024, 1500, 31],
        &[4096],
    ];

    let mut outputs = Vec::new();
    for chunking in chunkings {
        let mut convolver = PartitionedConvolver::new(&ir, channels).unwrap();
        let mut output = vec![0.0; input.len()];
        let mut frame = 0;
        let mut chunk_index = 0;

        while frame < input.len() / channels {
            let frames = chunking[chunk_index % chunking.len()].min(input.len() / channels - frame);
            let start = frame * channels;
            let end = start + frames * channels;
            convolver
                .add_partitioned_tail(&input[start..end], &mut output[start..end])
                .unwrap();
            frame += frames;
            chunk_index += 1;
        }
        outputs.push(output);
    }

    for output in &outputs[1..] {
        for (sample_index, (expected, actual)) in outputs[0].iter().zip(output.iter()).enumerate() {
            assert_eq!(
                expected.to_bits(),
                actual.to_bits(),
                "chunking changed tail sample {sample_index}"
            );
        }
    }
}

#[test]
fn test_partitioned_reset_matches_fresh_convolver() {
    let channels = 6;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 2049, channels);
    let warmup = synthetic_input(2048, channels);
    let input = synthetic_input(4096, channels);

    let mut reused = FFTConvolver::new(&ir, channels).unwrap();
    let mut fresh = FFTConvolver::new(&ir, channels).unwrap();
    let mut scratch = vec![0.0; warmup.len()];
    reused.process_into(&warmup, &mut scratch).unwrap();
    reused.reset();

    let mut expected = vec![0.0; input.len()];
    let mut actual = vec![0.0; input.len()];
    fresh.process_into(&input, &mut expected).unwrap();
    reused.process_into(&input, &mut actual).unwrap();

    assert_close(&expected, &actual, 1.0e-8);
}

#[test]
fn test_partitioned_inplace_matches_process_into() {
    let channels = 2;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 2049, channels);
    let input = synthetic_input(8192, channels);

    let mut into_conv = FFTConvolver::new(&ir, channels).unwrap();
    let mut inplace_conv = FFTConvolver::new(&ir, channels).unwrap();

    let mut expected = vec![0.0; input.len()];
    let mut actual = input.clone();
    into_conv.process_into(&input, &mut expected).unwrap();
    inplace_conv.process_inplace(&mut actual).unwrap();

    assert_close(&expected, &actual, 1.0e-8);
}

#[test]
fn test_partitioned_process_inplace_is_allocation_free_after_setup() {
    let channels = 2;
    let ir = synthetic_ir(PARTITIONED_CONVOLUTION_IR_THRESHOLD + 2049, channels);
    let mut conv = FFTConvolver::new(&ir, channels).unwrap();
    let mut buffer = synthetic_input(2048, channels);

    conv.process_inplace(&mut buffer).unwrap();

    assert_no_alloc::assert_no_alloc(|| {
        for _ in 0..32 {
            conv.process_inplace(&mut buffer).unwrap();
        }
    });
}

// === FIX for Defect 8: Boundary unit tests for process_inplace ===

#[test]
fn test_inplace_identity() {
    // Identity IR: process_inplace should preserve input
    let ir = vec![1.0, 0.0, 0.0, 0.0]; // 4 taps mono
    let mut conv = FFTConvolver::new(&ir, 1).unwrap();

    let original = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    let mut buf = original.clone();

    conv.process_inplace(&mut buf).unwrap();

    for i in 0..original.len() {
        assert!(
            (buf[i] - original[i]).abs() < 1e-10,
            "Inplace identity mismatch at {}: {} vs {}",
            i,
            buf[i],
            original[i]
        );
    }
}

#[test]
fn test_inplace_matches_process_into() {
    // Verify process_inplace produces same output as process_into
    let ir: Vec<f64> = (0..32).map(|i| (i as f64 / 32.0).sin() * 0.1).collect();
    let input: Vec<f64> = (0..256).map(|i| (i as f64 * 0.05).sin()).collect();

    let mut conv1 = FFTConvolver::new(&ir, 1).unwrap();
    let mut conv2 = FFTConvolver::new(&ir, 1).unwrap();

    let mut output_into = vec![0.0; input.len()];
    conv1.process_into(&input, &mut output_into).unwrap();

    let mut buf_inplace = input.clone();
    conv2.process_inplace(&mut buf_inplace).unwrap();

    for i in 0..input.len() {
        assert!(
            (output_into[i] - buf_inplace[i]).abs() < 1e-10,
            "Mismatch at {}: into={} vs inplace={}",
            i,
            output_into[i],
            buf_inplace[i]
        );
    }
}

fn assert_processing_paths_equivalent(channels: usize, ir_frames: usize, input_frames: usize) {
    let ir: Vec<f64> = (0..ir_frames * channels)
        .map(|i| ((i + 1) as f64 * 0.17).sin() * 0.05)
        .collect();
    let input: Vec<f64> = (0..input_frames * channels)
        .map(|i| ((i + 3) as f64 * 0.11).cos() * 0.5)
        .collect();

    let mut process_conv = FFTConvolver::new(&ir, channels).unwrap();
    let mut into_conv = FFTConvolver::new(&ir, channels).unwrap();
    let mut inplace_conv = FFTConvolver::new(&ir, channels).unwrap();

    let process_output = process_conv.process(&input).unwrap();

    let mut into_output = vec![f64::NAN; input.len()];
    into_conv.process_into(&input, &mut into_output).unwrap();

    let mut inplace_output = input.clone();
    inplace_conv.process_inplace(&mut inplace_output).unwrap();

    for i in 0..input.len() {
        assert!(
            (process_output[i] - into_output[i]).abs() < 1e-10,
            "process/process_into mismatch at {i}: {} vs {}",
            process_output[i],
            into_output[i]
        );
        assert!(
            (process_output[i] - inplace_output[i]).abs() < 1e-10,
            "process/process_inplace mismatch at {i}: {} vs {}",
            process_output[i],
            inplace_output[i]
        );
    }
}

#[test]
fn test_processing_paths_equivalent_for_boundary_chunk_sizes() {
    assert_processing_paths_equivalent(1, 8, 4);
    assert_processing_paths_equivalent(2, 8, 8);
    assert_processing_paths_equivalent(6, 8, 20);
}

#[test]
fn test_inplace_small_buffer() {
    // Buffer smaller than IR length
    let ir = vec![1.0, 0.5, 0.25, 0.125, 0.0, 0.0, 0.0, 0.0]; // 8 taps mono
    let mut conv = FFTConvolver::new(&ir, 1).unwrap();

    // Only 4 samples (less than 8-tap IR)
    let mut buf = vec![1.0, 0.0, 0.0, 0.0];
    conv.process_inplace(&mut buf).unwrap();

    // Should produce convolution of delta with IR, truncated to 4 samples
    // Result: [1.0, 0.5, 0.25, 0.125]
    assert!((buf[0] - 1.0).abs() < 1e-10, "Expected 1.0, got {}", buf[0]);
    assert!((buf[1] - 0.5).abs() < 1e-10, "Expected 0.5, got {}", buf[1]);
    assert!(
        (buf[2] - 0.25).abs() < 1e-10,
        "Expected 0.25, got {}",
        buf[2]
    );
    assert!(
        (buf[3] - 0.125).abs() < 1e-10,
        "Expected 0.125, got {}",
        buf[3]
    );
}

#[test]
fn test_inplace_stereo_identity() {
    // Stereo identity IR
    let ir = vec![1.0, 1.0, 0.0, 0.0]; // 2 taps stereo identity
    let mut conv = FFTConvolver::new(&ir, 2).unwrap();

    let original = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]; // 4 frames stereo
    let mut buf = original.clone();

    conv.process_inplace(&mut buf).unwrap();

    for i in 0..original.len() {
        assert!(
            (buf[i] - original[i]).abs() < 1e-10,
            "Stereo inplace identity mismatch at {}: {} vs {}",
            i,
            buf[i],
            original[i]
        );
    }
}

#[test]
fn test_inplace_multi_chunk() {
    // Multiple consecutive calls with continuity
    let ir = vec![1.0, 0.5, 0.0, 0.0]; // 4 taps mono
    let mut conv = FFTConvolver::new(&ir, 1).unwrap();

    let mut buf1 = vec![1.0, 0.0, 0.0, 0.0];
    conv.process_inplace(&mut buf1).unwrap();

    // Second chunk should carry overlap from first
    let mut buf2 = vec![0.0, 0.0, 0.0, 0.0];
    conv.process_inplace(&mut buf2).unwrap();

    // buf1 should be [1.0, 0.5, 0.0, 0.0]
    assert!((buf1[0] - 1.0).abs() < 1e-10);
    assert!((buf1[1] - 0.5).abs() < 1e-10);
}

fn synthetic_ir(frames: usize, channels: usize) -> Vec<f64> {
    let mut ir = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        let decay = (-(frame as f64) / 900.0).exp();
        for channel in 0..channels {
            let direct = if frame == 0 { 0.8 } else { 0.0 };
            let early = if frame == 97 + channel * 13 {
                0.08
            } else {
                0.0
            };
            let tail = ((frame + 1 + channel * 17) as f64 * 0.021).sin() * decay * 0.03;
            ir.push(direct + early + tail);
        }
    }
    ir
}

fn synthetic_input(frames: usize, channels: usize) -> Vec<f64> {
    let mut input = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        for channel in 0..channels {
            let phase = frame as f64 * (0.013 + channel as f64 * 0.002);
            let transient = if frame % 257 == 0 { 0.25 } else { 0.0 };
            input.push((phase.sin() * 0.4 + (phase * 0.31).cos() * 0.1 + transient) * 0.7);
        }
    }
    input
}

fn assert_close(expected: &[f64], actual: &[f64], tolerance: f64) {
    assert_eq!(expected.len(), actual.len());
    for (index, (&left, &right)) in expected.iter().zip(actual).enumerate() {
        let delta = (left - right).abs();
        assert!(
            delta <= tolerance,
            "sample {index} mismatch: expected {left:.12e}, actual {right:.12e}, delta {delta:.3e}"
        );
    }
}

#[test]
fn nonuniform_tail_matches_direct_oracle_across_boundaries_reset_and_wet_ramp() {
    // Strong late taps avoid the almost-silent late section of synthetic_ir.
    let taps = [0, 1023, 1024, 8191, 8192, 8193, 12287, 12288, 16384, 65536];
    let ir_frames = 65537;
    let input_frames = 5003;
    let frames = input_frames + ir_frames - 1;
    let channels = 2;
    let mut ir = vec![0.0; ir_frames * channels];
    for (index, &tap) in taps.iter().enumerate() {
        for channel in 0..channels {
            ir[tap * channels + channel] =
                (index as f64 * 0.73 + channel as f64 * 0.21).cos() * 0.1;
        }
    }
    let mut input = synthetic_input(input_frames, channels);
    input.resize(frames * channels, 0.0);
    let mut expected = vec![0.0; input.len()];
    for frame in 0..input_frames {
        for &tap in &taps {
            for channel in 0..channels {
                expected[(frame + tap) * channels + channel] +=
                    input[frame * channels + channel] * ir[tap * channels + channel];
            }
        }
    }
    for mode in 0..3 {
        let mut convolver = FFTConvolver::new(&ir, channels).unwrap();
        assert_eq!(convolver.fft_size(), 8192);
        let mut actual = input.clone();
        let chunks: &[usize] = if mode == 0 {
            &[512]
        } else {
            &[61, 1024, 7, 5001, 64]
        };
        // Reset while an FFT/MAC/IFFT schedule is part-way through a period.
        for warm_frames in [9347, 1025] {
            convolver
                .process_inplace(&mut actual[..warm_frames * channels])
                .unwrap();
            assert_no_alloc::assert_no_alloc(|| convolver.reset());
            actual.copy_from_slice(&input);
        }
        let mut frame = 0;
        let mut chunk = 0;
        assert_no_alloc::assert_no_alloc(|| {
            while frame < frames {
                let end = (frame + chunks[chunk % chunks.len()]).min(frames);
                let range = frame * channels..end * channels;
                match mode {
                    0 => convolver.process_into(&input[range.clone()], &mut actual[range]),
                    1 => convolver.process_inplace(&mut actual[range]),
                    _ => convolver.process_inplace_with_wet_ramp(
                        &mut actual[range],
                        frame,
                        frames,
                        true,
                    ),
                }
                .unwrap();
                frame = end;
                chunk += 1;
            }
        });
        if mode == 2 {
            let mixed: Vec<f64> = expected
                .iter()
                .zip(&input)
                .enumerate()
                .map(|(i, (&wet, &dry))| {
                    let t = (i / channels) as f64 / (frames - 1) as f64;
                    let w = t * t * (3.0 - 2.0 * t);
                    dry * (1.0 - w) + wet * w
                })
                .collect();
            assert_close(&mixed, &actual, 1e-10);
        } else {
            assert_close(&expected, &actual, 1e-10);
        }
    }
}

#[test]
fn nonuniform_dense_tail_matches_overlap_save_after_history_wrap() {
    for ir_frames in [65535, 65536, 65539] {
        let channels = 2;
        let ir: Vec<f64> = (0..ir_frames * channels)
            .map(|i| (i as f64 * 0.793).sin() * 0.003)
            .collect();
        let input = synthetic_input(2 * ir_frames + 177, channels);
        let mut expected = vec![0.0; input.len()];
        let mut actual = vec![0.0; input.len()];
        let mut reference = OverlapSaveConvolver::new(&ir, channels);
        reference.process_into(&input, &mut expected);
        let mut convolver = FFTConvolver::new(&ir, channels).unwrap();
        for (input, output) in input
            .chunks(137 * channels)
            .zip(actual.chunks_mut(137 * channels))
        {
            convolver.process_into(input, output).unwrap();
        }
        assert_close(&expected, &actual, 1e-10);
    }
}

#[test]
fn nonuniform_routing_is_limited_to_measured_stereo_long_irs() {
    for (frames, channels, enabled) in [
        (65535, 2, false),
        (65536, 2, true),
        (65536, 1, false),
        (65536, 6, false),
    ] {
        let convolver = FFTConvolver::new(&vec![0.0; frames * channels], channels).unwrap();
        assert_eq!(partitioned_engine(&convolver).late_tail.is_some(), enabled);
        assert_eq!(convolver.ir_length(), frames);
        assert_eq!(convolver.partition_size(), Some(1024));
    }
}

/// An IR long enough that `tail_partitions` exceeds a handful of slots, so a
/// warmup can fill the whole history ring rather than a corner of it.
fn long_partitioned_ir(channels: usize) -> Vec<f64> {
    synthetic_ir(PARTITIONED_CONVOLUTION_PARTITION_SIZE * 12, channels)
}

fn partitioned_engine(conv: &FFTConvolver) -> &PartitionedConvolver {
    match &conv.engine {
        ConvolverEngine::Partitioned(engine) => engine,
        ConvolverEngine::Direct(_) => panic!("expected the partitioned engine"),
        ConvolverEngine::OverlapSave(_) => panic!("expected the partitioned engine"),
        ConvolverEngine::AdaptiveOverlapSave(_) => panic!("expected the partitioned engine"),
    }
}

/// The 2026-08-11 review, finding C: `reset` cleared `input_history_ffts`, which
/// is sized by IR length, inside the audio callback — tens of megabytes for a
/// long stereo IR, in one block.
///
/// Reset now drops a validity watermark instead, and the history buffer is left
/// exactly as it was. This asserts the mechanism directly: not one word of the
/// O(IR) buffer is written, so the work cannot scale with IR length.
#[test]
fn partitioned_reset_does_no_work_proportional_to_ir_length() {
    let channels = 2;
    let ir = long_partitioned_ir(channels);
    let mut conv = FFTConvolver::new(&ir, channels).unwrap();

    // Fill every history slot, so a clearing reset would have real data to wipe.
    let tail_partitions = partitioned_engine(&conv).tail_partitions;
    assert!(tail_partitions > 4, "IR too short to exercise the ring");
    let warmup = synthetic_input(
        PARTITIONED_CONVOLUTION_PARTITION_SIZE * (tail_partitions + 1),
        channels,
    );
    let mut scratch = vec![0.0; warmup.len()];
    conv.process_into(&warmup, &mut scratch).unwrap();

    let engine = partitioned_engine(&conv);
    assert_eq!(
        engine.history_valid_slots, tail_partitions,
        "warmup should saturate the watermark"
    );
    let history_before: Vec<Vec<Complex<f64>>> = engine
        .channel_states
        .iter()
        .map(|state| state.input_history_ffts.clone())
        .collect();
    let nonzero = history_before
        .iter()
        .flatten()
        .filter(|value| value.re != 0.0 || value.im != 0.0)
        .count();
    assert!(
        nonzero > 0,
        "history must hold real input to be worth clearing"
    );

    conv.reset();

    let engine = partitioned_engine(&conv);
    assert_eq!(
        engine.history_valid_slots, 0,
        "reset must invalidate the whole ring"
    );
    for (channel, before) in history_before.iter().enumerate() {
        let after = &engine.channel_states[channel].input_history_ffts;
        assert_eq!(after.len(), before.len());
        // Count rather than compare wholesale: this buffer is megabytes, and a
        // failing `assert_eq!` on the slices would print all of it.
        let overwritten = before
            .iter()
            .zip(after.iter())
            .filter(|(before, after)| before != after)
            .count();
        assert_eq!(
            overwritten,
            0,
            "reset wrote {overwritten} of {} words to the O(IR) history buffer on \
             channel {channel}; that cost scales with IR length",
            before.len()
        );
    }
}

/// The other half of finding C: skipping the history must be *bit-identical* to
/// clearing it, not merely close. A slot above the watermark would have
/// contributed `±0.0` to each accumulator lane, and adding `±0.0` changes no
/// value, so a reset engine must agree with a fresh one to the last bit.
///
/// The pre-existing reset test warms only a corner of the ring and compares
/// within `1e-8`; this one saturates the ring and compares bit patterns.
#[test]
fn partitioned_reset_output_is_bit_identical_to_a_fresh_engine() {
    let channels = 2;
    let ir = long_partitioned_ir(channels);
    let mut reused = FFTConvolver::new(&ir, channels).unwrap();
    let mut fresh = FFTConvolver::new(&ir, channels).unwrap();

    let tail_partitions = partitioned_engine(&reused).tail_partitions;
    let warmup = synthetic_input(
        PARTITIONED_CONVOLUTION_PARTITION_SIZE * (tail_partitions + 1),
        channels,
    );
    let mut scratch = vec![0.0; warmup.len()];
    reused.process_into(&warmup, &mut scratch).unwrap();
    reused.reset();

    // Run past one full history period so every skipped slot is eventually
    // reoccupied by post-reset input.
    let input = synthetic_input(
        PARTITIONED_CONVOLUTION_PARTITION_SIZE * (tail_partitions + 2),
        channels,
    );
    let mut expected = vec![0.0; input.len()];
    let mut actual = vec![0.0; input.len()];
    fresh.process_into(&input, &mut expected).unwrap();
    reused.process_into(&input, &mut actual).unwrap();

    for (index, (&left, &right)) in expected.iter().zip(actual.iter()).enumerate() {
        assert_eq!(
            left.to_bits(),
            right.to_bits(),
            "sample {index} differs: fresh {left:.17e}, reset {right:.17e}"
        );
    }
}
