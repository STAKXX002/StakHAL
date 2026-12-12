use crate::adapter::stm32::Stm32CubeAdapter;
use crate::adapter::traits::{Confidence, DetectionResult, ProjectAdapter};
use std::path::Path;
use std::sync::Arc;

/// Outcome of running all registered adapters against a project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectionOutcome {
    /// No registered adapter recognized the project directory.
    NoneFound,
    /// A single adapter strictly outranked all other candidates (or was the only match).
    Unique(DetectionResult),
    /// Multiple adapters tied for the highest confidence; ambiguity is never silently resolved.
    Ambiguous {
        top_confidence: Confidence,
        candidates: Vec<DetectionResult>,
    },
}

/// Registry holding built-in (and test/custom) `ProjectAdapter` implementations.
#[derive(Clone)]
pub struct AdapterRegistry {
    adapters: Vec<Arc<dyn ProjectAdapter>>,
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl AdapterRegistry {
    /// Create an empty registry with no adapters registered.
    pub fn empty() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    /// Create a registry pre-populated with StakHAL's built-in adapters.
    pub fn with_builtins() -> Self {
        let mut reg = Self::empty();
        reg.register(Stm32CubeAdapter);
        reg
    }

    /// Register a `ProjectAdapter`. Replaces an existing entry with the same `id` if present.
    pub fn register<A: ProjectAdapter + 'static>(&mut self, adapter: A) {
        let arc: Arc<dyn ProjectAdapter> = Arc::new(adapter);
        let id = arc.id();
        self.adapters.retain(|existing| existing.id() != id);
        self.adapters.push(arc);
    }

    /// Look up a registered adapter by its string id.
    pub fn get(&self, id: &str) -> Option<Arc<dyn ProjectAdapter>> {
        self.adapters.iter().find(|a| a.id() == id).cloned()
    }

    /// Return all registered adapter ids in registration order.
    pub fn registered_ids(&self) -> Vec<&'static str> {
        self.adapters.iter().map(|a| a.id()).collect()
    }

    /// Run `detect()` across all adapters and return all matches ranked by descending confidence,
    /// breaking ties deterministically by `adapter_id`.
    pub fn detect_ranked(&self, project_dir: &Path) -> Vec<DetectionResult> {
        let mut results: Vec<DetectionResult> = self
            .adapters
            .iter()
            .filter_map(|adapter| adapter.detect(project_dir))
            .collect();

        results.sort_by(|a, b| {
            b.confidence
                .cmp(&a.confidence)
                .then_with(|| a.adapter_id.cmp(&b.adapter_id))
        });

        results
    }

    /// Detect adapters for `project_dir` and report `NoneFound`, `Unique`, or `Ambiguous` on a tie.
    pub fn detect_outcome(&self, project_dir: &Path) -> DetectionOutcome {
        let ranked = self.detect_ranked(project_dir);
        let Some(first) = ranked.first() else {
            return DetectionOutcome::NoneFound;
        };

        let top_confidence = first.confidence;
        let top_candidates: Vec<DetectionResult> = ranked
            .into_iter()
            .take_while(|res| res.confidence == top_confidence)
            .collect();

        if top_candidates.len() == 1 {
            DetectionOutcome::Unique(top_candidates.into_iter().next().unwrap())
        } else {
            DetectionOutcome::Ambiguous {
                top_confidence,
                candidates: top_candidates,
            }
        }
    }
}
