use stakhal_core::adapter::{
    AdapterError, AdapterProfile, AdapterRegistry, BannerSpec, BuildPlan, CommandSpec, Confidence,
    DetectionOutcome, DetectionResult, FlashPlan, HardwareModel, ProjectAdapter, Step,
    Stm32CubeAdapter,
};
use std::fs;
use std::path::{Path, PathBuf};

struct FakeAdapter {
    id: &'static str,
    display_name: &'static str,
    marker_file: &'static str,
    confidence: Confidence,
}

impl ProjectAdapter for FakeAdapter {
    fn id(&self) -> &'static str {
        self.id
    }

    fn display_name(&self) -> &'static str {
        self.display_name
    }

    fn detect(&self, project_dir: &Path) -> Option<DetectionResult> {
        if project_dir.join(self.marker_file).is_file() {
            Some(DetectionResult {
                adapter_id: self.id.to_string(),
                display_name: self.display_name.to_string(),
                confidence: self.confidence,
                evidence: vec![self.marker_file.to_string()],
                target_hint: None,
            })
        } else {
            None
        }
    }

    fn load_hardware_model(&self, _project_dir: &Path) -> Result<HardwareModel, AdapterError> {
        Err(AdapterError::Message("fake adapter model".to_string()))
    }

    fn build_plan(&self, project_dir: &Path, _profile: &AdapterProfile) -> BuildPlan {
        BuildPlan {
            commands: vec![CommandSpec::new("fake-build", vec![], project_dir)],
            ..Default::default()
        }
    }

    fn flash_plan(
        &self,
        project_dir: &Path,
        _profile: &AdapterProfile,
        artifact: &Path,
    ) -> FlashPlan {
        FlashPlan {
            steps: vec![Step::Command(CommandSpec::new(
                "fake-flash",
                vec![artifact.display().to_string()],
                project_dir,
            ))],
            cleanup: Vec::new(),
            ..Default::default()
        }
    }

    fn banner_spec(&self) -> BannerSpec {
        BannerSpec::new(vec!["FAKE_BUILD:".to_string()], r"FAKE_BUILD:\s+\S+", 2000)
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stakhal_registry_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn registry_reports_none_and_unique_match() {
    let reg = AdapterRegistry::with_builtins();

    let empty = temp_dir("none");
    assert_eq!(reg.detect_outcome(&empty), DetectionOutcome::NoneFound);
    assert!(reg.detect_ranked(&empty).is_empty());
    let _ = fs::remove_dir_all(&empty);

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    match reg.detect_outcome(&fixtures.join("aa_ns_stm32")) {
        DetectionOutcome::Unique(res) => {
            assert_eq!(res.adapter_id, Stm32CubeAdapter::ID);
            assert_eq!(res.confidence, Confidence::Certain);
        }
        other => panic!("expected Unique match, got {:?}", other),
    }
}

#[test]
fn registry_ranks_by_confidence_across_multiple_adapters() {
    let mut reg = AdapterRegistry::with_builtins();
    reg.register(FakeAdapter {
        id: "esp-idf",
        display_name: "Fake ESP-IDF",
        marker_file: "sdkconfig",
        confidence: Confidence::Weak,
    });

    let dir = temp_dir("ranked");
    fs::write(dir.join("AA_STM.ioc"), "Mcu.Family=STM32F4\n").unwrap();
    fs::create_dir_all(dir.join("Core/Src")).unwrap();
    fs::write(
        dir.join("Core/Src/main.c"),
        "int main(void) { return 0; }\n",
    )
    .unwrap();
    fs::write(dir.join("sdkconfig"), "# fake\n").unwrap();

    let ranked = reg.detect_ranked(&dir);
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0].adapter_id, Stm32CubeAdapter::ID);
    assert_eq!(ranked[0].confidence, Confidence::Certain);
    assert_eq!(ranked[1].adapter_id, "esp-idf");
    assert_eq!(ranked[1].confidence, Confidence::Weak);

    match reg.detect_outcome(&dir) {
        DetectionOutcome::Unique(winner) => assert_eq!(winner.adapter_id, Stm32CubeAdapter::ID),
        other => panic!("expected Certain to win strictly, got {:?}", other),
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn registry_reports_ambiguity_on_confidence_tie() {
    let mut reg = AdapterRegistry::with_builtins();
    reg.register(FakeAdapter {
        id: "fake-board",
        display_name: "Fake Board",
        marker_file: "board.cfg",
        confidence: Confidence::Certain,
    });

    let dir = temp_dir("ambiguous");
    fs::write(dir.join("AA_STM.ioc"), "Mcu.Family=STM32F4\n").unwrap();
    fs::create_dir_all(dir.join("Core/Src")).unwrap();
    fs::write(
        dir.join("Core/Src/main.c"),
        "int main(void) { return 0; }\n",
    )
    .unwrap();
    fs::write(dir.join("board.cfg"), "target=fake\n").unwrap();

    match reg.detect_outcome(&dir) {
        DetectionOutcome::Ambiguous {
            top_confidence,
            candidates,
        } => {
            assert_eq!(top_confidence, Confidence::Certain);
            assert_eq!(candidates.len(), 2);
            let ids: Vec<&str> = candidates.iter().map(|c| c.adapter_id.as_str()).collect();
            assert!(ids.contains(&"fake-board"));
            assert!(ids.contains(&Stm32CubeAdapter::ID));
        }
        other => panic!("expected Ambiguous outcome on tie, got {:?}", other),
    }

    let _ = fs::remove_dir_all(&dir);
}
