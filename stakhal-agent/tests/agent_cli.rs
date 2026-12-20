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

#[test]
fn cli_rollback_failure_and_failed_state_exit_70() {
    use minisign::{KeyAlgorithm, KeyPair};
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let kp = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    let pub_path = tmp.path().join("minisign.pub");
    fs::write(&pub_path, kp.pk.to_box().unwrap().to_string()).unwrap();

    let state_dir = tmp.path().join("state");
    let project_dir = tmp.path().join("project");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&project_dir).unwrap();

    // Seed last-good v0.1.0 and staged v0.2.0 (signed with kp)
    let fw010 = b"fw-010";
    let lg = stakhal_agent::state::store_last_good_image(
        &state_dir,
        "v0.1.0",
        fw010,
        &stakhal_agent::verify::sha256_hex(fw010),
    )
    .unwrap();

    let fw020 = b"fw-020-bad";
    let sha020 = stakhal_agent::verify::sha256_hex(fw020);
    let man020 = serde_json::to_vec(&stakhal_agent::verify::ReleaseManifest {
        tag: "v0.2.0".to_string(),
        commit: "0123456789abcdef".to_string(),
        expected_banner: "AA_BUILD: v0.2.0".to_string(),
        mcu: "STM32F446RET6".to_string(),
        preset: "Release".to_string(),
        size_bytes: fw020.len() as u64,
        sha256: sha020.clone(),
        created_at: "2026-12-19T00:00:00Z".to_string(),
    })
    .unwrap();
    let sig020 = minisign::sign(
        Some(&kp.pk),
        &kp.sk,
        Cursor::new(&man020),
        Some("timestamp:1\tfile:manifest.json\thashed"),
        None,
    )
    .unwrap()
    .to_string()
    .into_bytes();
    let staged = stakhal_agent::state::stage_release_files(
        &state_dir, "v0.2.0", &man020, &sig020, fw020, &sha020,
    )
    .unwrap();

    stakhal_agent::state::save_state_and_status(
        &state_dir,
        &stakhal_agent::state::AgentState {
            installed_tag: Some("v0.1.0".to_string()),
            last_good: Some(lg),
            staged: Some(staged),
            phase: stakhal_agent::state::AgentPhase::Staged,
            ..Default::default()
        },
    )
    .unwrap();

    // Fake CLI executable: responds to `banner` with v0.1.0 and fails every `flash` with exit 3.
    let fake_cli = tmp.path().join("fake-cli.sh");
    fs::write(
        &fake_cli,
        r#"#!/bin/sh
if [ "$1" = "banner" ]; then
  printf '{"event":"banner","port":"/dev/serial0","baud":115200,"banner":"AA_BUILD: v0.1.0","value":"v0.1.0","kind":{"Release":"v0.1.0"},"kind_label":"Release","matched_expect":null}\n'
  exit 0
fi
exit 3
"#,
    )
    .unwrap();
    let mut perms = fs::metadata(&fake_cli).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_cli, perms).unwrap();

    let cfg_path = tmp.path().join("config.toml");
    fs::write(
        &cfg_path,
        format!(
            "[trust]\npublic_key_file = \"{}\"\n\n[paths]\nstate_dir = \"{}\"\ncli = \"{}\"\nproject_dir = \"{}\"\n",
            pub_path.display(),
            state_dir.display(),
            fake_cli.display(),
            project_dir.display(),
        ),
    )
    .unwrap();

    // 1. `apply` fails install (exit 3) AND fails rollback (exit 3) -> terminal Failed + process exit 70
    let apply_out = Command::new(bin())
        .args(["--config", cfg_path.to_str().unwrap(), "apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(apply_out.status.code(), Some(70));
    let st = stakhal_agent::state::load_state(&state_dir).unwrap();
    assert_eq!(st.phase, stakhal_agent::state::AgentPhase::Failed);

    // 2. Subsequent `run` immediately exits with process code 70
    let run_out = Command::new(bin())
        .args(["--config", cfg_path.to_str().unwrap(), "run"])
        .output()
        .unwrap();
    assert_eq!(run_out.status.code(), Some(70));
}

#[test]
fn cli_refuses_unparsable_public_key_on_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let corrupt_pub = tmp.path().join("corrupt.pub");
    fs::write(&corrupt_pub, "not a valid minisign key\n").unwrap();
    let cfg_path = write_test_config(tmp.path(), &corrupt_pub);

    for subcmd in ["run", "check"] {
        let out = Command::new(bin())
            .args(["--config", cfg_path.to_str().unwrap(), subcmd])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "subcommand {subcmd}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("failed to parse minisign public key"),
            "unexpected stderr for {subcmd}: {stderr}"
        );
    }
}
