use std::fs;
use std::path::Path;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_stakhal-agent")
}

fn write_test_config(dir: &Path, pub_key_path: &Path) -> std::path::PathBuf {
    let cfg_path = dir.join("config.toml");
    let state_dir = dir.join("state");
    let project_dir = dir.join("project");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&project_dir).unwrap();
    let content = format!(
        "[trust]\npublic_key_file = \"{}\"\n\n[paths]\nstate_dir = \"{}\"\ncli = \"/usr/local/bin/stakhal-cli\"\nproject_dir = \"{}\"\n",
        pub_key_path.display(),
        state_dir.display(),
        project_dir.display(),
    );
    fs::write(&cfg_path, content).unwrap();
    cfg_path
}

#[test]
fn cli_verify_release_accepts_real_v0_1_0_and_rejects_tampered() {
    let tmp = tempfile::tempdir().unwrap();
    let fixture_dir = Path::new("tests/fixtures/v0.1.0");
    let pub_key = fs::canonicalize(fixture_dir.join("minisign.pub")).unwrap();
    let cfg_path = write_test_config(tmp.path(), &pub_key);

    let ok_out = Command::new(bin())
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "verify-release",
            fixture_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(ok_out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&ok_out.stdout).contains("PASS: v0.1.0"));

    // Tampered copy -> exit 2
    let tampered = tmp.path().join("tampered");
    fs::create_dir_all(&tampered).unwrap();
    fs::copy(
        fixture_dir.join("manifest.json"),
        tampered.join("manifest.json"),
    )
    .unwrap();
    fs::copy(
        fixture_dir.join("manifest.json.minisig"),
        tampered.join("manifest.json.minisig"),
    )
    .unwrap();
    let mut fw = fs::read(fixture_dir.join("firmware.bin")).unwrap();
    fw[0] ^= 0x01;
    fs::write(tampered.join("firmware.bin"), fw).unwrap();

    let bad_out = Command::new(bin())
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "verify-release",
            tampered.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_out.stderr).contains("FAIL:"));
}

#[test]
fn cli_refuses_placeholder_public_key_and_reports_status_json() {
    let tmp = tempfile::tempdir().unwrap();
    let placeholder_pub = tmp.path().join("minisign.pub");
    fs::write(&placeholder_pub, "untrusted comment: PLACEHOLDER\n").unwrap();
    let cfg_path = write_test_config(tmp.path(), &placeholder_pub);

    let run_out = Command::new(bin())
        .args(["--config", cfg_path.to_str().unwrap(), "run"])
        .output()
        .unwrap();
    assert_eq!(run_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&run_out.stderr).contains("placeholder"));

    let status_out = Command::new(bin())
        .args(["--config", cfg_path.to_str().unwrap(), "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(status_out.status.code(), Some(0));
    let parsed: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(parsed["phase"], "idle");
}

#[test]
fn example_deploy_config_parses_and_validates() {
    let cfg =
        stakhal_agent::config::AgentConfig::from_file(Path::new("../deploy/config.example.toml"))
            .unwrap();
    assert_eq!(cfg.policy.mode, stakhal_agent::config::PolicyMode::Manual);
    assert!(cfg.policy.require_last_good);
}
