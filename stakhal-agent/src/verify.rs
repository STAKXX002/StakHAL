use crate::config::{SourceConfig, TrustConfig, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES};
use crate::release::{SelectedRelease, ASSET_FIRMWARE, ASSET_MANIFEST, ASSET_SIGNATURE};
use crate::traits::{http_get_checked, is_strict_release_tag, HttpError, HttpTransport};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub tag: String,
    pub commit: String,
    pub expected_banner: String,
    pub mcu: String,
    pub preset: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct VerifiedRelease {
    pub manifest: ReleaseManifest,
    pub manifest_raw: Vec<u8>,
    pub signature_raw: Vec<u8>,
    pub firmware: Vec<u8>,
    pub computed_sha256: String,
}

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("HTTP download error: {0}")]
    Http(#[from] HttpError),
    #[error("I/O error reading release file '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("signature file exceeded {MAX_SIGNATURE_BYTES} bytes")]
    SignatureTooLarge,
    #[error("manifest file exceeded {MAX_MANIFEST_BYTES} bytes")]
    ManifestTooLarge,
    #[error("firmware file exceeded max_firmware_bytes ({max_bytes})")]
    FirmwareTooLarge { max_bytes: u64 },
    #[error("signature encoding invalid: {0}")]
    InvalidSignatureFormat(String),
    #[error("signature verification failed: {0}")]
    BadSignature(String),
    #[error("manifest JSON invalid: {0}")]
    InvalidManifestJson(#[from] serde_json::Error),
    #[error("manifest tag '{actual}' is not a valid strict release tag")]
    InvalidManifestTag { actual: String },
    #[error("manifest tag mismatch: expected '{expected}', got '{actual}'")]
    TagMismatch { expected: String, actual: String },
    #[error("manifest expected_banner mismatch: expected '{expected}', got '{actual}'")]
    BannerMismatch { expected: String, actual: String },
    #[error("manifest expected_banner '{banner}' contains disallowed '-dirty'")]
    DirtyBanner { banner: String },
    #[error("manifest mcu mismatch: expected '{expected}', got '{actual}'")]
    McuMismatch { expected: String, actual: String },
    #[error("manifest preset mismatch: expected '{expected}', got '{actual}'")]
    PresetMismatch { expected: String, actual: String },
    #[error("manifest size_bytes {size} out of allowed bounds (1..={max})")]
    OversizeManifest { size: u64, max: u64 },
    #[error("manifest sha256 '{sha256}' is not a valid 64-char hex digest")]
    InvalidManifestSha256 { sha256: String },
    #[error("firmware size mismatch: manifest claims {expected} bytes, actual {actual} bytes")]
    ActualSizeMismatch { expected: u64, actual: u64 },
    #[error("firmware sha256 mismatch: expected '{expected}', got '{actual}'")]
    Sha256Mismatch { expected: String, actual: String },
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Verify the detached minisign signature against raw manifest bytes BEFORE parsing JSON.
pub fn verify_manifest_signature(
    public_key: &PublicKey,
    manifest_bytes: &[u8],
    signature_bytes: &[u8],
) -> Result<(), VerifyError> {
    let sig_str = std::str::from_utf8(signature_bytes)
        .map_err(|e| VerifyError::InvalidSignatureFormat(e.to_string()))?;
    let sig = Signature::decode(sig_str)
        .map_err(|e| VerifyError::InvalidSignatureFormat(e.to_string()))?;
    public_key
        .verify(manifest_bytes, &sig, false)
        .map_err(|e| VerifyError::BadSignature(e.to_string()))?;
    Ok(())
}

/// Parse and validate signed manifest metadata before downloading or accepting the firmware binary.
pub fn parse_and_validate_manifest(
    manifest_bytes: &[u8],
    expected_tag: Option<&str>,
    trust: &TrustConfig,
) -> Result<ReleaseManifest, VerifyError> {
    let manifest: ReleaseManifest = serde_json::from_slice(manifest_bytes)?;
    if !is_strict_release_tag(&manifest.tag) {
        return Err(VerifyError::InvalidManifestTag {
            actual: manifest.tag,
        });
    }
    if let Some(exp_tag) = expected_tag {
        if manifest.tag != exp_tag {
            return Err(VerifyError::TagMismatch {
                expected: exp_tag.to_string(),
                actual: manifest.tag,
            });
        }
    }
    if manifest.expected_banner.contains("-dirty") {
        return Err(VerifyError::DirtyBanner {
            banner: manifest.expected_banner,
        });
    }
    let expected_banner = format!("AA_BUILD: {}", manifest.tag);
    if manifest.expected_banner != expected_banner {
        return Err(VerifyError::BannerMismatch {
            expected: expected_banner,
            actual: manifest.expected_banner,
        });
    }
    if manifest.mcu != trust.mcu {
        return Err(VerifyError::McuMismatch {
            expected: trust.mcu.clone(),
            actual: manifest.mcu,
        });
    }
    if manifest.preset != trust.preset {
        return Err(VerifyError::PresetMismatch {
            expected: trust.preset.clone(),
            actual: manifest.preset,
        });
    }
    if manifest.size_bytes == 0 || manifest.size_bytes > trust.max_firmware_bytes {
        return Err(VerifyError::OversizeManifest {
            size: manifest.size_bytes,
            max: trust.max_firmware_bytes,
        });
    }
    if manifest.sha256.len() != 64 || !manifest.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(VerifyError::InvalidManifestSha256 {
            sha256: manifest.sha256,
        });
    }
    Ok(manifest)
}

/// Verify signature, manifest fields, firmware size, and firmware SHA-256 from in-memory bytes.
pub fn verify_release_bytes(
    public_key: &PublicKey,
    expected_tag: Option<&str>,
    trust: &TrustConfig,
    manifest_raw: Vec<u8>,
    signature_raw: Vec<u8>,
    firmware: Vec<u8>,
) -> Result<VerifiedRelease, VerifyError> {
    if signature_raw.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err(VerifyError::SignatureTooLarge);
    }
    if manifest_raw.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(VerifyError::ManifestTooLarge);
    }
    verify_manifest_signature(public_key, &manifest_raw, &signature_raw)?;
    let manifest = parse_and_validate_manifest(&manifest_raw, expected_tag, trust)?;
    verify_firmware_against_manifest(&manifest, &firmware)?;
    let computed_sha256 = manifest.sha256.to_ascii_lowercase();
    Ok(VerifiedRelease {
        manifest,
        manifest_raw,
        signature_raw,
        firmware,
        computed_sha256,
    })
}

pub fn verify_firmware_against_manifest(
    manifest: &ReleaseManifest,
    firmware: &[u8],
) -> Result<(), VerifyError> {
    let actual_size = firmware.len() as u64;
    if actual_size != manifest.size_bytes {
        return Err(VerifyError::ActualSizeMismatch {
            expected: manifest.size_bytes,
            actual: actual_size,
        });
    }
    let actual_sha = sha256_hex(firmware);
    let expected_sha = manifest.sha256.to_ascii_lowercase();
    if actual_sha != expected_sha {
        return Err(VerifyError::Sha256Mismatch {
            expected: expected_sha,
            actual: actual_sha,
        });
    }
    Ok(())
}

/// Download and verify a selected GitHub release step-by-step:
/// 1) signature + manifest within limits, 2) signature check BEFORE JSON parse,
/// 3) manifest checks, 4) firmware download within `max_firmware_bytes`, 5) size + SHA-256 check.
pub fn download_and_verify_release(
    transport: &dyn HttpTransport,
    source: &SourceConfig,
    trust: &TrustConfig,
    public_key: &PublicKey,
    selected: &SelectedRelease,
    github_token: Option<&str>,
) -> Result<VerifiedRelease, VerifyError> {
    let timeout = Duration::from_secs(source.request_timeout_s);
    let sig_resp = http_get_checked(
        transport,
        &selected.signature_url,
        &[("Accept", "application/octet-stream")],
        github_token,
        &source.allowed_hosts,
        timeout,
        MAX_SIGNATURE_BYTES,
    )?;
    let man_resp = http_get_checked(
        transport,
        &selected.manifest_url,
        &[("Accept", "application/octet-stream")],
        github_token,
        &source.allowed_hosts,
        timeout,
        MAX_MANIFEST_BYTES,
    )?;

    verify_manifest_signature(public_key, &man_resp.body, &sig_resp.body)?;
    let manifest = parse_and_validate_manifest(&man_resp.body, Some(&selected.tag), trust)?;

    let fw_resp = http_get_checked(
        transport,
        &selected.firmware_url,
        &[("Accept", "application/octet-stream")],
        github_token,
        &source.allowed_hosts,
        timeout,
        trust.max_firmware_bytes,
    )?;

    verify_firmware_against_manifest(&manifest, &fw_resp.body)?;

    Ok(VerifiedRelease {
        computed_sha256: manifest.sha256.to_ascii_lowercase(),
        manifest,
        manifest_raw: man_resp.body,
        signature_raw: sig_resp.body,
        firmware: fw_resp.body,
    })
}

fn read_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, VerifyError> {
    let meta = fs::metadata(path).map_err(|source| VerifyError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if meta.len() > max_bytes {
        return Err(if max_bytes == MAX_SIGNATURE_BYTES {
            VerifyError::SignatureTooLarge
        } else if max_bytes == MAX_MANIFEST_BYTES {
            VerifyError::ManifestTooLarge
        } else {
            VerifyError::FirmwareTooLarge { max_bytes }
        });
    }
    let mut file = File::open(path).map_err(|source| VerifyError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut buf = Vec::new();
    let mut handle = (&mut file).take(max_bytes + 1);
    handle
        .read_to_end(&mut buf)
        .map_err(|source| VerifyError::Io {
            path: path.display().to_string(),
            source,
        })?;
    if buf.len() as u64 > max_bytes {
        return Err(if max_bytes == MAX_SIGNATURE_BYTES {
            VerifyError::SignatureTooLarge
        } else if max_bytes == MAX_MANIFEST_BYTES {
            VerifyError::ManifestTooLarge
        } else {
            VerifyError::FirmwareTooLarge { max_bytes }
        });
    }
    Ok(buf)
}

/// Offline verification of a local directory containing `manifest.json`, `manifest.json.minisig`,
/// and `firmware.bin`.
pub fn verify_release_dir(
    dir: &Path,
    public_key: &PublicKey,
    trust: &TrustConfig,
) -> Result<VerifiedRelease, VerifyError> {
    let sig_raw = read_file_bounded(&dir.join(ASSET_SIGNATURE), MAX_SIGNATURE_BYTES)?;
    let man_raw = read_file_bounded(&dir.join(ASSET_MANIFEST), MAX_MANIFEST_BYTES)?;
    verify_manifest_signature(public_key, &man_raw, &sig_raw)?;
    let manifest = parse_and_validate_manifest(&man_raw, None, trust)?;
    let fw_raw = read_file_bounded(&dir.join(ASSET_FIRMWARE), trust.max_firmware_bytes)?;
    verify_firmware_against_manifest(&manifest, &fw_raw)?;
    Ok(VerifiedRelease {
        computed_sha256: manifest.sha256.to_ascii_lowercase(),
        manifest,
        manifest_raw: man_raw,
        signature_raw: sig_raw,
        firmware: fw_raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_public_key_file;
    use minisign::{KeyAlgorithm, KeyPair};
    use std::io::Cursor;

    fn sign_test_manifest(kp: &KeyPair, manifest_bytes: &[u8]) -> Vec<u8> {
        minisign::sign(
            Some(&kp.pk),
            &kp.sk,
            Cursor::new(manifest_bytes),
            Some("timestamp:1\tfile:manifest.json\thashed"),
            None,
        )
        .unwrap()
        .to_string()
        .into_bytes()
    }

    fn verify_pk_from_keypair(kp: &KeyPair) -> PublicKey {
        let box_str = kp.pk.to_box().unwrap().to_string();
        PublicKey::decode(box_str.trim()).unwrap()
    }

    #[test]
    fn real_v0_1_0_fixture_verifies_and_detects_single_byte_tamper() {
        let dir = Path::new("tests/fixtures/v0.1.0");
        assert!(
            dir.join("manifest.json").is_file(),
            "v0.1.0 fixture missing"
        );
        let pk = load_public_key_file(&dir.join("minisign.pub")).unwrap();
        let trust = TrustConfig::default();

        let verified = verify_release_dir(dir, &pk, &trust).unwrap();
        assert_eq!(verified.manifest.tag, "v0.1.0");
        assert_eq!(verified.manifest.expected_banner, "AA_BUILD: v0.1.0");
        assert_eq!(verified.firmware.len(), 29248);

        // Flip 1 byte of manifest.json -> signature verification must fail!
        let mut tampered_manifest = verified.manifest_raw.clone();
        tampered_manifest[10] ^= 0x01;
        let err = verify_release_bytes(
            &pk,
            Some("v0.1.0"),
            &trust,
            tampered_manifest,
            verified.signature_raw,
            verified.firmware,
        )
        .unwrap_err();
        assert!(matches!(err, VerifyError::BadSignature(_)));
    }

    #[test]
    fn verifies_signature_before_parsing_manifest_and_rejects_every_mismatch() {
        let kp = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let pk = verify_pk_from_keypair(&kp);
        let trust = TrustConfig::default();
        let fw = vec![0x42u8; 128];
        let sha = sha256_hex(&fw);

        let build_manifest =
            |tag: &str, banner: &str, mcu: &str, preset: &str, size: u64, digest: &str| {
                serde_json::to_vec(&ReleaseManifest {
                    tag: tag.to_string(),
                    commit: "0123456789abcdef".to_string(),
                    expected_banner: banner.to_string(),
                    mcu: mcu.to_string(),
                    preset: preset.to_string(),
                    size_bytes: size,
                    sha256: digest.to_string(),
                    created_at: "2026-12-19T00:00:00Z".to_string(),
                })
                .unwrap()
            };

        // Bad signature with INVALID JSON -> must fail with BadSignature BEFORE Json parse!
        let garbage_manifest = b"{not json".to_vec();
        let other_kp = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let wrong_sig = sign_test_manifest(&other_kp, &garbage_manifest);
        let err = verify_release_bytes(
            &pk,
            Some("v0.2.0"),
            &trust,
            garbage_manifest,
            wrong_sig,
            fw.clone(),
        )
        .unwrap_err();
        assert!(matches!(err, VerifyError::BadSignature(_)));

        // Tag mismatch
        let m = build_manifest(
            "v0.2.1",
            "AA_BUILD: v0.2.1",
            "STM32F446RET6",
            "Release",
            128,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::TagMismatch { .. }));

        // Dirty banner
        let m = build_manifest(
            "v0.2.0",
            "AA_BUILD: v0.2.0-dirty",
            "STM32F446RET6",
            "Release",
            128,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::DirtyBanner { .. }));

        // Banner mismatch (no dirty)
        let m = build_manifest(
            "v0.2.0",
            "STAKHAL_BUILD: v0.2.0",
            "STM32F446RET6",
            "Release",
            128,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::BannerMismatch { .. }));

        // Wrong MCU
        let m = build_manifest(
            "v0.2.0",
            "AA_BUILD: v0.2.0",
            "STM32H743",
            "Release",
            128,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::McuMismatch { .. }));

        // Wrong preset
        let m = build_manifest(
            "v0.2.0",
            "AA_BUILD: v0.2.0",
            "STM32F446RET6",
            "Debug",
            128,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::PresetMismatch { .. }));

        // Oversize in manifest
        let m = build_manifest(
            "v0.2.0",
            "AA_BUILD: v0.2.0",
            "STM32F446RET6",
            "Release",
            trust.max_firmware_bytes + 1,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::OversizeManifest { .. }));

        // Wrong actual size
        let m = build_manifest(
            "v0.2.0",
            "AA_BUILD: v0.2.0",
            "STM32F446RET6",
            "Release",
            127,
            &sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw.clone()).unwrap_err();
        assert!(matches!(err, VerifyError::ActualSizeMismatch { .. }));

        // SHA-256 mismatch
        let bad_sha = "0".repeat(64);
        let m = build_manifest(
            "v0.2.0",
            "AA_BUILD: v0.2.0",
            "STM32F446RET6",
            "Release",
            128,
            &bad_sha,
        );
        let s = sign_test_manifest(&kp, &m);
        let err = verify_release_bytes(&pk, Some("v0.2.0"), &trust, m, s, fw).unwrap_err();
        assert!(matches!(err, VerifyError::Sha256Mismatch { .. }));
    }
}
