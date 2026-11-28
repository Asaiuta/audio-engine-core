use std::hint::black_box;
use std::process::Command;
use std::time::Instant;

use serde::{Deserialize, Serialize};

pub mod support;

use audio_engine_core::config::{PhaseResponse, ResampleQuality};
use audio_engine_core::processor::StreamingResampler;
use support::{
    environment_json, generated_unix_ms, parse_pinned_probe_args, pin_current_thread,
    summarize_trials, write_json, BenchEnvironment, BenchMode, PerfArgs, PinnedSchedulingState,
    TrialDistribution, REPORT_SCHEMA_VERSION,
};

const CASES: [InitCase; 2] = [
    InitCase {
        id: "high_minimum_44100_to_48000",
        from_rate: 44_100,
        to_rate: 48_000,
    },
    InitCase {
        id: "high_minimum_48000_to_96000",
        from_rate: 48_000,
        to_rate: 96_000,
    },
];
const CHANNELS: usize = 2;
const REPEATED_CONSTRUCTIONS: usize = 8;

#[derive(Clone, Copy)]
struct InitCase {
    id: &'static str,
    from_rate: u32,
    to_rate: u32,
}

#[derive(Debug, Deserialize, Serialize)]
struct InitReport {
    schema_version: u32,
    probe: String,
    generated_unix_ms: u128,
    mode: BenchMode,
    environment: BenchEnvironment,
    conditions: InitConditions,
    cases: Vec<InitResult>,
}

#[derive(Debug, Deserialize, Serialize)]
struct InitConditions {
    channels: usize,
    quality: String,
    phase: String,
    trials: usize,
    repeated_constructions_per_trial: usize,
    pinned: bool,
    pin_core: Option<usize>,
    scheduling: Option<PinnedSchedulingState>,
    timing_scope: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct InitResult {
    case_id: String,
    from_rate_hz: u32,
    to_rate_hz: u32,
    cold_first_construction_ns: TrialDistribution,
    subsequent_construction_ns: TrialDistribution,
}

#[derive(Debug, Deserialize, Serialize)]
struct ChildTrial {
    cold_first_construction_ns: f64,
    subsequent_construction_ns: Vec<f64>,
}

fn main() -> Result<(), String> {
    let argv = std::env::args().skip(1).collect::<Vec<_>>();
    if argv.first().is_some_and(|argument| argument == "--child") {
        return run_child(&argv[1..]);
    }

    let pinned = parse_pinned_probe_args(argv)?;
    let args = PerfArgs::parse(pinned.remaining)?;
    if args.help {
        print_help();
        return Ok(());
    }
    let scheduling = if pinned.enabled {
        Some(pin_current_thread(pinned.core)?)
    } else {
        None
    };
    let (trials, mode) = workload(args.mode);
    let mut cases = Vec::with_capacity(CASES.len());
    for case in CASES {
        let mut cold_samples = Vec::with_capacity(trials);
        let mut subsequent_samples = Vec::with_capacity(trials * REPEATED_CONSTRUCTIONS);
        for _ in 0..trials {
            let mut command =
                Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
            command.arg("--child").arg(case.id);
            if pinned.enabled {
                command
                    .arg("--pinned")
                    .arg("--pin-core")
                    .arg(pinned.core.to_string());
            }
            let output = command.output().map_err(|error| {
                format!("failed to launch isolated initialization trial: {error}")
            })?;
            if !output.status.success() {
                return Err(format!(
                    "initialization child {} failed: {}",
                    case.id,
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            let trial: ChildTrial = serde_json::from_slice(&output.stdout)
                .map_err(|error| format!("invalid initialization child report: {error}"))?;
            if trial.subsequent_construction_ns.len() != REPEATED_CONSTRUCTIONS {
                return Err(format!(
                    "{} returned {} repeated construction samples, expected {}",
                    case.id,
                    trial.subsequent_construction_ns.len(),
                    REPEATED_CONSTRUCTIONS
                ));
            }
            cold_samples.push(trial.cold_first_construction_ns);
            subsequent_samples.extend(trial.subsequent_construction_ns);
        }
        cases.push(InitResult {
            case_id: case.id.to_string(),
            from_rate_hz: case.from_rate,
            to_rate_hz: case.to_rate,
            cold_first_construction_ns: summarize_trials(cold_samples)?,
            subsequent_construction_ns: summarize_trials(subsequent_samples)?,
        });
    }

    let report = InitReport {
        schema_version: REPORT_SCHEMA_VERSION,
        probe: "audio_resampler_init_perf".to_string(),
        generated_unix_ms: generated_unix_ms(),
        mode,
        environment: BenchEnvironment::capture(),
        conditions: InitConditions {
            channels: CHANNELS,
            quality: "high".to_string(),
            phase: "minimum".to_string(),
            trials,
            repeated_constructions_per_trial: REPEATED_CONSTRUCTIONS,
            pinned: pinned.enabled,
            pin_core: pinned.enabled.then_some(pinned.core),
            scheduling,
            timing_scope:
                "constructor_only_in_fresh_child_process_per_trial; process_startup_excluded"
                    .to_string(),
        },
        cases,
    };
    println!(
        "audio_resampler_init_perf mode={} trials={} repeated_constructions_per_trial={} pinned={}",
        report.mode.as_str(),
        report.conditions.trials,
        report.conditions.repeated_constructions_per_trial,
        report.conditions.pinned
    );
    println!(
        "audio_resampler_init_environment {}",
        environment_json(&report.environment)?
    );
    for case in &report.cases {
        println!(
            "resampler_init case={} cold_median_us={:.3} cold_p95_us={:.3} subsequent_median_us={:.3} subsequent_p95_us={:.3}",
            case.case_id,
            case.cold_first_construction_ns.median / 1_000.0,
            case.cold_first_construction_ns.p95 / 1_000.0,
            case.subsequent_construction_ns.median / 1_000.0,
            case.subsequent_construction_ns.p95 / 1_000.0,
        );
    }
    if let Some(path) = args.out {
        write_json(
            &path,
            &report,
            "resampler initialization performance report",
        )?;
    }
    Ok(())
}

fn run_child(argv: &[String]) -> Result<(), String> {
    let case_id = argv
        .first()
        .ok_or_else(|| "initialization child requires a case id".to_string())?;
    let case = CASES
        .iter()
        .find(|case| case.id == case_id)
        .ok_or_else(|| format!("unknown initialization case '{case_id}'"))?;
    let pinned = parse_pinned_probe_args(argv[1..].to_vec())?;
    if pinned.enabled {
        pin_current_thread(pinned.core)?;
    }

    let cold_first_construction_ns = construct(case)?;
    let mut subsequent_construction_ns = Vec::with_capacity(REPEATED_CONSTRUCTIONS);
    for _ in 0..REPEATED_CONSTRUCTIONS {
        subsequent_construction_ns.push(construct(case)?);
    }
    let report = ChildTrial {
        cold_first_construction_ns,
        subsequent_construction_ns,
    };
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn construct(case: &InitCase) -> Result<f64, String> {
    let start = Instant::now();
    let resampler = StreamingResampler::with_quality(
        CHANNELS,
        case.from_rate,
        case.to_rate,
        PhaseResponse::Minimum,
        ResampleQuality::High,
    )
    .map_err(|error| error.to_string())?;
    let elapsed_ns = start.elapsed().as_nanos() as f64;
    black_box(resampler);
    Ok(elapsed_ns.max(1.0))
}

fn workload(mode: BenchMode) -> (usize, BenchMode) {
    let trials = match mode {
        BenchMode::Quick => 5,
        BenchMode::Full => 11,
        BenchMode::Heavy => 15,
    };
    (trials, mode)
}

fn print_help() {
    println!(
        "Usage: cargo bench --bench audio_resampler_init_perf -- [--quick|--heavy] [--pinned] [--pin-core <core>] [--out <json>]\n\
         Measures one cold construction and repeated same-process constructions in isolated child processes."
    );
}
