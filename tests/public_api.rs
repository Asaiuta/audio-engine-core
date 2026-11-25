//! Package-specific public API snapshots using the shared workspace test helper.
#[path = "support/public_api.rs"]
mod public_api;
use public_api::{assert_matrix_matches_baseline, Matrix};
use std::path::PathBuf;

const ALL_FEATURES: Matrix = Matrix {
    label: "--all-features",
    snapshot: "tests/public-api-all-features.txt",
    all_features: true,
    no_default_features: false,
    features: &[],
    target_dir: "target/public-api/all-features",
};

const RUBATO_ONLY: Matrix = Matrix {
    label: "--no-default-features --features rubato",
    snapshot: "tests/public-api-rubato.txt",
    all_features: false,
    no_default_features: true,
    features: &["rubato"],
    target_dir: "target/public-api/rubato",
};

/// Exercises the optional worker API without requiring the native SoXR library.
const RUBATO_STRETCH: Matrix = Matrix {
    label: "--no-default-features --features rubato,stretch",
    snapshot: "tests/public-api-rubato-stretch.txt",
    all_features: false,
    no_default_features: true,
    features: &["rubato", "stretch"],
    target_dir: "target/public-api/rubato-stretch",
};

/// The surface downstream crates get from a plain dependency line.
///
/// This is not redundant with the other two. `ALL_FEATURES` enables `soxr`,
/// which wins the backend priority and therefore never renders the rubato
/// backend's auto traits, and `RUBATO_ONLY` omits `http` and `loudness-db` and
/// therefore never renders `NetworkError` or `LoudnessDatabaseError`. Neither
/// one covers the combination an ordinary `cargo add` produces, which is the
/// surface most downstream builds actually see.
const DEFAULT_FEATURES: Matrix = Matrix {
    label: "default features",
    snapshot: "tests/public-api-default.txt",
    all_features: false,
    no_default_features: false,
    features: &[],
    target_dir: "target/public-api/default",
};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn all_features_surface_matches_the_committed_baseline() {
    assert_matrix_matches_baseline(&crate_root(), "audio-engine-core", &ALL_FEATURES);
}

#[test]
fn rubato_only_surface_matches_the_committed_baseline() {
    assert_matrix_matches_baseline(&crate_root(), "audio-engine-core", &RUBATO_ONLY);
}

#[test]
fn rubato_stretch_surface_matches_the_committed_baseline() {
    assert_matrix_matches_baseline(&crate_root(), "audio-engine-core", &RUBATO_STRETCH);
}

#[test]
fn default_feature_surface_matches_the_committed_baseline() {
    assert_matrix_matches_baseline(&crate_root(), "audio-engine-core", &DEFAULT_FEATURES);
}
