use stakhal_core::source::GitContext;
use stakhal_core::target::TargetDefinition;
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn test_golden_file_aa_ns_stm32_header_output() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_path = manifest_dir.join("tests/fixtures/golden_aa_ns_stm32_build_info.h");
    let golden_bytes =
        fs::read(&golden_path).expect("Failed to read AA_NS_STM32 golden header fixture");

    let target = TargetDefinition::aa_ns_stm32();
    let generated = target.render_header("abcdef12");

    assert_eq!(
        generated.as_bytes(),
        golden_bytes.as_slice(),
        "Generated AA_NS_STM32 header must be byte-identical to golden fixture"
    );
}

#[test]
fn test_regression_guard_aa_ns_stm_header_unchanged() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_path = manifest_dir.join("tests/fixtures/golden_aa_ns_stm_build_info.h");
    let golden_bytes =
        fs::read(&golden_path).expect("Failed to read AA_NS_STM golden header fixture");

    let target = TargetDefinition::legacy();
    let generated = target.render_header("test1234");

    assert_eq!(
        generated.as_bytes(),
        golden_bytes.as_slice(),
        "Legacy AA_NS_STM header must remain 100% byte-identical to original output"
    );
}

#[test]
fn test_golden_file_aa_ns_stm32_git_header_output() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_path = manifest_dir.join("tests/fixtures/golden_aa_ns_stm32_git_build_info.h");
    let golden_bytes =
        fs::read(&golden_path).expect("Failed to read AA_NS_STM32 git golden header fixture");

    let git_ctx = GitContext {
        repo_root: PathBuf::from("/tmp/AA_NS_STM32"),
        branch: Some("feat/uart5-pi-comm".to_string()),
        detached: false,
        short_hash: "abcdef1".to_string(),
        full_hash: "abcdef1234567890".to_string(),
        dirty: false,
        ahead: None,
        behind: None,
    };

    let target = TargetDefinition::aa_ns_stm32();
    let generated = target.render_header_with_git("abcdef1", Some(&git_ctx));

    assert_eq!(
        generated.as_bytes(),
        golden_bytes.as_slice(),
        "Generated AA_NS_STM32 header with git macros must match golden fixture"
    );
}

#[test]
fn test_golden_file_aa_ns_stm_git_detached_dirty_header_output() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_path = manifest_dir.join("tests/fixtures/golden_aa_ns_stm_git_build_info.h");
    let golden_bytes =
        fs::read(&golden_path).expect("Failed to read AA_NS_STM git golden header fixture");

    let git_ctx = GitContext {
        repo_root: PathBuf::from("/tmp/AA_NS_STM"),
        branch: None,
        detached: true,
        short_hash: "deadbee".to_string(),
        full_hash: "deadbeef12345678".to_string(),
        dirty: true,
        ahead: None,
        behind: None,
    };

    let target = TargetDefinition::legacy();
    let generated = target.render_header_with_git("deadbee-dirty", Some(&git_ctx));

    assert_eq!(
        generated.as_bytes(),
        golden_bytes.as_slice(),
        "Generated AA_NS_STM header with detached+dirty git macros must match golden fixture"
    );

    // Non-git fallback still populates macros safely without losing hash compatibility
    let non_git = target.render_header_with_git("unknown", None);
    assert!(non_git.contains("#define STAKHAL_BUILD_HASH \"unknown\""));
    assert!(non_git.contains("#define STAKHAL_BUILD_BRANCH \"unknown\""));
    assert!(non_git.contains("#define STAKHAL_BUILD_COMMIT \"unknown\""));
    assert!(non_git.contains("#define STAKHAL_BUILD_DIRTY 0"));
    assert!(non_git.contains("#define STAKHAL_BUILD_DETACHED 0"));
}
