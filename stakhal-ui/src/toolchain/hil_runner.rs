use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::time::Instant;

const MAX_RECENT_RX_LINES: usize = 16;
const PARTIAL_LINE_IDLE_FLUSH_MS: u64 = 120;

/// Condition required before advancing from one HIL test step to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepGate {
    /// Wait a fixed duration in milliseconds after transmitting the command.
    FixedDelayMs(u64),
    /// Wait until the parsed FSM state matches `state`, then dwell `dwell_ms`.
    WaitForState { state: String, dwell_ms: u64 },
    /// Wait until an incoming serial line matches `pattern`, then dwell `dwell_ms`.
    WaitForMatch { pattern: String, dwell_ms: u64 },
}

impl StepGate {
    /// Returns a concise human-readable description of what this gate expects.
    pub fn describe(&self) -> String {
        match self {
            StepGate::FixedDelayMs(ms) => format!("Delay {} ms", ms),
            StepGate::WaitForState { state, dwell_ms } => {
                if *dwell_ms > 0 {
                    format!("State '{}' + {} ms dwell", state, dwell_ms)
                } else {
                    format!("State '{}'", state)
                }
            }
            StepGate::WaitForMatch { pattern, dwell_ms } => {
                if *dwell_ms > 0 {
                    format!("Match '{}' + {} ms dwell", pattern, dwell_ms)
                } else {
                    format!("Match '{}'", pattern)
                }
            }
        }
    }
}

/// Single step in a repeatable hardware-in-the-loop test sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HilStep {
    pub command: String,
    pub gate: StepGate,
    pub timeout_ms: u64,
    #[serde(default)]
    pub label: Option<String>,
}

impl HilStep {
    pub fn new(command: impl Into<String>, gate: StepGate, timeout_ms: u64) -> Self {
        Self {
            command: command.into(),
            gate,
            timeout_ms,
            label: None,
        }
    }
}

/// Configuration for a HIL endurance soak test run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HilConfig {
    pub iterations: u32,
    pub steps: Vec<HilStep>,
    pub fault_patterns: Vec<String>,
    pub fault_states: Vec<String>,
    pub stop_on_boot_banner: bool,
    pub emergency_stop_cmd: Option<String>,
}

impl Default for HilConfig {
    fn default() -> Self {
        Self {
            iterations: 100,
            steps: Vec::new(),
            fault_patterns: vec![
                "FAULT".to_string(),
                "ERROR".to_string(),
                "HARDFAULT".to_string(),
                "ASSERT".to_string(),
                "PANIC".to_string(),
                "OVERCURRENT".to_string(),
                "OVERTEMP".to_string(),
                "WDT".to_string(),
            ],
            fault_states: vec!["FAULT".to_string(), "ERROR".to_string(), "ERR".to_string()],
            stop_on_boot_banner: true,
            emergency_stop_cmd: Some("STOP".to_string()),
        }
    }
}

/// High-level execution state of the HIL runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HilStatus {
    Idle,
    Running,
    Paused,
    Completed,
    Faulted,
    Stopped,
}

impl HilStatus {
    pub fn is_active(self) -> bool {
        matches!(self, HilStatus::Running | HilStatus::Paused)
    }

    pub fn label(self) -> &'static str {
        match self {
            HilStatus::Idle => "IDLE",
            HilStatus::Running => "RUNNING",
            HilStatus::Paused => "PAUSED",
            HilStatus::Completed => "PASSED",
            HilStatus::Faulted => "FAULTED",
            HilStatus::Stopped => "STOPPED",
        }
    }
}

/// Diagnostic reason capturing why an endurance run halted immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HilFaultReason {
    StepTimeout {
        iteration: u32,
        step_index: usize,
        command: String,
        expected: String,
        timeout_ms: u64,
    },
    FaultPatternMatched {
        iteration: u32,
        step_index: usize,
        pattern: String,
        line: String,
    },
    FaultStateEntered {
        iteration: u32,
        step_index: usize,
        state: String,
    },
    UnexpectedBootBanner {
        iteration: u32,
        step_index: usize,
        hash: String,
        is_dirty: bool,
    },
    SerialDisconnected {
        iteration: u32,
        step_index: usize,
        reason: String,
    },
}

impl fmt::Display for HilFaultReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HilFaultReason::StepTimeout {
                iteration,
                step_index,
                command,
                expected,
                timeout_ms,
            } => write!(
                f,
                "Iter {} Step {} ('{}') timed out after {} ms waiting for {}",
                iteration,
                step_index + 1,
                command,
                timeout_ms,
                expected
            ),
            HilFaultReason::FaultPatternMatched {
                iteration,
                step_index,
                pattern,
                line,
            } => write!(
                f,
                "Iter {} Step {} matched fault pattern '{}' on RX: {}",
                iteration,
                step_index + 1,
                pattern,
                line
            ),
            HilFaultReason::FaultStateEntered {
                iteration,
                step_index,
                state,
            } => write!(
                f,
                "Iter {} Step {} target entered fault state '{}'",
                iteration,
                step_index + 1,
                state
            ),
            HilFaultReason::UnexpectedBootBanner {
                iteration,
                step_index,
                hash,
                is_dirty,
            } => write!(
                f,
                "Iter {} Step {} unexpected target reset / boot banner ({}{})",
                iteration,
                step_index + 1,
                hash,
                if *is_dirty { "-dirty" } else { "" }
            ),
            HilFaultReason::SerialDisconnected {
                iteration,
                step_index,
                reason,
            } => write!(
                f,
                "Iter {} Step {} serial link lost: {}",
                iteration,
                step_index + 1,
                reason
            ),
        }
    }
}

/// Accumulated latency metrics for a single step index across iterations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepTimingStats {
    pub completed_count: u64,
    pub min_ms: u64,
    pub max_ms: u64,
    pub total_ms: u64,
}

impl StepTimingStats {
    pub fn record(&mut self, duration_ms: u64) {
        if self.completed_count == 0 {
            self.min_ms = duration_ms;
            self.max_ms = duration_ms;
        } else {
            self.min_ms = self.min_ms.min(duration_ms);
            self.max_ms = self.max_ms.max(duration_ms);
        }
        self.completed_count += 1;
        self.total_ms = self.total_ms.saturating_add(duration_ms);
    }

    pub fn avg_ms(&self) -> f64 {
        if self.completed_count == 0 {
            0.0
        } else {
            self.total_ms as f64 / self.completed_count as f64
        }
    }
}

/// Inputs fed into [`HilRunner::handle_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HilEvent {
    Tick(Instant),
    RxLine(String),
    MatchedState(String),
    BootBanner { hash: String, is_dirty: bool },
    SerialError(String),
    SerialDisconnected,
}

/// Side-effect commands returned by [`HilRunner`] for the UI / serial layer to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HilAction {
    SendCommand {
        command: String,
        iteration: u32,
        step_index: usize,
    },
    SendEmergencyStop {
        command: String,
        reason: String,
    },
    LogMessage(String),
}

/// Immutable status snapshot used to render UI progress and export failure reports.
#[derive(Debug, Clone)]
pub struct HilProgressSnapshot {
    pub status: HilStatus,
    pub current_iteration: u32,
    pub total_iterations: u32,
    pub current_step_index: usize,
    pub total_steps: usize,
    pub passed_iterations: u32,
    pub passed_steps: u64,
    pub elapsed_total_ms: u64,
    pub fault_reason: Option<HilFaultReason>,
    pub step_stats: Vec<StepTimingStats>,
    pub recent_rx_lines: Vec<String>,
}

/// Buffers incoming UART chunks into clean `\n`-terminated lines, flushing stale
/// fragments (e.g. non-newline prompts) after an idle timeout.
#[derive(Debug, Default, Clone)]
pub struct SerialLineAccumulator {
    partial: String,
    last_rx_at: Option<Instant>,
}

impl SerialLineAccumulator {
    pub fn clear(&mut self) {
        self.partial.clear();
        self.last_rx_at = None;
    }

    /// Appends a received text chunk and returns complete trimmed lines.
    pub fn push_chunk(&mut self, chunk: &str, now: Instant) -> Vec<String> {
        let normalized = chunk.replace("\r\n", "\n").replace('\r', "\n");
        self.partial.push_str(&normalized);
        self.last_rx_at = Some(now);

        let mut complete = Vec::new();
        while let Some(pos) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=pos).collect();
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                complete.push(trimmed.to_string());
            }
        }
        if self.partial.is_empty() {
            self.last_rx_at = None;
        }
        complete
    }

    /// Flushes any trailing partial text if no more bytes arrived within the idle window.
    pub fn flush_if_stale(&mut self, now: Instant) -> Option<String> {
        let last = self.last_rx_at?;
        if self.partial.trim().is_empty() {
            self.partial.clear();
            self.last_rx_at = None;
            return None;
        }
        if now.saturating_duration_since(last).as_millis() as u64 >= PARTIAL_LINE_IDLE_FLUSH_MS {
            let flushed = self.partial.trim().to_string();
            self.partial.clear();
            self.last_rx_at = None;
            if !flushed.is_empty() {
                return Some(flushed);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepPhase {
    WaitingForGate,
    Dwelling { entered_dwell_at: Instant },
}

/// Deterministic state machine for Hardware-in-the-Loop (HIL) soak/endurance tests.
///
/// The runner is completely UI- and serial-transport-agnostic: callers feed [`HilEvent`]s
/// with monotonic timestamps and execute the returned [`HilAction`] list.
#[derive(Debug, Clone)]
pub struct HilRunner {
    config: HilConfig,
    status: HilStatus,
    current_iteration: u32,
    current_step_index: usize,
    passed_iterations: u32,
    passed_steps: u64,
    started_at: Option<Instant>,
    paused_at: Option<Instant>,
    paused_accumulated_ms: u64,
    ended_at: Option<Instant>,
    step_started_at: Option<Instant>,
    step_phase: StepPhase,
    step_stats: Vec<StepTimingStats>,
    fault_reason: Option<HilFaultReason>,
    recent_rx_lines: VecDeque<String>,
    line_accumulator: SerialLineAccumulator,
}

impl Default for HilRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl HilRunner {
    pub fn new() -> Self {
        Self {
            config: HilConfig::default(),
            status: HilStatus::Idle,
            current_iteration: 0,
            current_step_index: 0,
            passed_iterations: 0,
            passed_steps: 0,
            started_at: None,
            paused_at: None,
            paused_accumulated_ms: 0,
            ended_at: None,
            step_started_at: None,
            step_phase: StepPhase::WaitingForGate,
            step_stats: Vec::new(),
            fault_reason: None,
            recent_rx_lines: VecDeque::with_capacity(MAX_RECENT_RX_LINES),
            line_accumulator: SerialLineAccumulator::default(),
        }
    }

    pub fn config(&self) -> &HilConfig {
        &self.config
    }

    pub fn status(&self) -> HilStatus {
        self.status
    }

    pub fn fault_reason(&self) -> Option<&HilFaultReason> {
        self.fault_reason.as_ref()
    }

    pub fn snapshot(&self, now: Instant) -> HilProgressSnapshot {
        HilProgressSnapshot {
            status: self.status,
            current_iteration: self.current_iteration,
            total_iterations: self.config.iterations,
            current_step_index: self.current_step_index,
            total_steps: self.config.steps.len(),
            passed_iterations: self.passed_iterations,
            passed_steps: self.passed_steps,
            elapsed_total_ms: self.elapsed_total_ms(now),
            fault_reason: self.fault_reason.clone(),
            step_stats: self.step_stats.clone(),
            recent_rx_lines: self.recent_rx_lines.iter().cloned().collect(),
        }
    }

    /// Validates `config` and starts iteration 1, step 0 at timestamp `now`.
    pub fn start(&mut self, config: HilConfig, now: Instant) -> Result<Vec<HilAction>, String> {
        if config.iterations == 0 {
            return Err("Iterations must be at least 1".to_string());
        }
        if config.steps.is_empty() {
            return Err("Add at least one command step before starting".to_string());
        }
        for (idx, step) in config.steps.iter().enumerate() {
            if step.command.trim().is_empty() {
                return Err(format!("Step {} has an empty command", idx + 1));
            }
            if let StepGate::WaitForState { state, .. } = &step.gate {
                if state.trim().is_empty() {
                    return Err(format!("Step {} requires a target state name", idx + 1));
                }
            }
            if let StepGate::WaitForMatch { pattern, .. } = &step.gate {
                if pattern.trim().is_empty() {
                    return Err(format!("Step {} requires a serial match pattern", idx + 1));
                }
            }
            if step.timeout_ms == 0 && !matches!(step.gate, StepGate::FixedDelayMs(_)) {
                return Err(format!(
                    "Step {} timeout must be greater than 0 ms",
                    idx + 1
                ));
            }
        }

        self.config = config;
        self.status = HilStatus::Running;
        self.current_iteration = 1;
        self.current_step_index = 0;
        self.passed_iterations = 0;
        self.passed_steps = 0;
        self.started_at = Some(now);
        self.paused_at = None;
        self.paused_accumulated_ms = 0;
        self.ended_at = None;
        self.step_stats = vec![StepTimingStats::default(); self.config.steps.len()];
        self.fault_reason = None;
        self.recent_rx_lines.clear();
        self.line_accumulator.clear();

        let mut actions = vec![HilAction::LogMessage(format!(
            "[HIL] Started endurance soak test: {} iterations x {} steps",
            self.config.iterations,
            self.config.steps.len()
        ))];
        actions.extend(self.dispatch_current_step(now));
        Ok(actions)
    }

    pub fn pause(&mut self, now: Instant) -> Vec<HilAction> {
        if self.status != HilStatus::Running {
            return Vec::new();
        }
        self.status = HilStatus::Paused;
        self.paused_at = Some(now);
        vec![HilAction::LogMessage(format!(
            "[HIL] Paused at Iter {}/{} Step {}",
            self.current_iteration,
            self.config.iterations,
            self.current_step_index + 1
        ))]
    }

    pub fn resume(&mut self, now: Instant) -> Vec<HilAction> {
        if self.status != HilStatus::Paused {
            return Vec::new();
        }
        if let Some(paused_at) = self.paused_at.take() {
            let paused_dur = now.saturating_duration_since(paused_at);
            self.paused_accumulated_ms = self
                .paused_accumulated_ms
                .saturating_add(paused_dur.as_millis() as u64);
            // Shift step & dwell timers forward so pause time does not trip step timeout.
            if let Some(ref mut step_start) = self.step_started_at {
                *step_start += paused_dur;
            }
            if let StepPhase::Dwelling {
                ref mut entered_dwell_at,
            } = self.step_phase
            {
                *entered_dwell_at += paused_dur;
            }
        }
        self.status = HilStatus::Running;
        vec![HilAction::LogMessage(format!(
            "[HIL] Resumed Iter {}/{} Step {}",
            self.current_iteration,
            self.config.iterations,
            self.current_step_index + 1
        ))]
    }

    /// Manually halts the test safely (sending emergency stop if configured).
    pub fn stop(&mut self, now: Instant, send_emergency_stop: bool) -> Vec<HilAction> {
        if !self.status.is_active() {
            return Vec::new();
        }
        self.status = HilStatus::Stopped;
        self.ended_at = Some(now);
        let mut actions = vec![HilAction::LogMessage(format!(
            "[HIL] Manually stopped at Iter {}/{} Step {}",
            self.current_iteration,
            self.config.iterations,
            self.current_step_index + 1
        ))];
        if send_emergency_stop {
            if let Some(stop_cmd) = self.emergency_stop_cmd_trimmed() {
                actions.push(HilAction::SendEmergencyStop {
                    command: stop_cmd,
                    reason: "Manual E-Stop requested".to_string(),
                });
            }
        }
        actions
    }

    /// Resets the HIL runner back to a clean [`HilStatus::Idle`] state.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Buffers raw UART text chunks and processes any completed lines immediately.
    pub fn push_serial_chunk(&mut self, chunk: &str, now: Instant) -> Vec<HilAction> {
        let lines = self.line_accumulator.push_chunk(chunk, now);
        let mut actions = Vec::new();
        for line in lines {
            actions.extend(self.handle_event(HilEvent::RxLine(line), now));
            if self.status != HilStatus::Running {
                break;
            }
        }
        actions
    }

    /// Processes a single HIL event and returns resulting actions.
    pub fn handle_event(&mut self, event: HilEvent, now: Instant) -> Vec<HilAction> {
        if self.status != HilStatus::Running {
            return Vec::new();
        }

        match event {
            HilEvent::RxLine(line) => self.on_rx_line(line, now),
            HilEvent::MatchedState(state) => self.on_matched_state(state, now),
            HilEvent::BootBanner { hash, is_dirty } => {
                if self.config.stop_on_boot_banner {
                    let reason = HilFaultReason::UnexpectedBootBanner {
                        iteration: self.current_iteration,
                        step_index: self.current_step_index,
                        hash,
                        is_dirty,
                    };
                    self.trigger_fault(reason, now, true)
                } else {
                    Vec::new()
                }
            }
            HilEvent::SerialError(err) => {
                let reason = HilFaultReason::SerialDisconnected {
                    iteration: self.current_iteration,
                    step_index: self.current_step_index,
                    reason: err,
                };
                self.trigger_fault(reason, now, false)
            }
            HilEvent::SerialDisconnected => {
                let reason = HilFaultReason::SerialDisconnected {
                    iteration: self.current_iteration,
                    step_index: self.current_step_index,
                    reason: "Port disconnected during active test".to_string(),
                };
                self.trigger_fault(reason, now, false)
            }
            HilEvent::Tick(tick_now) => {
                let mut actions = Vec::new();
                if let Some(flushed) = self.line_accumulator.flush_if_stale(tick_now) {
                    actions.extend(self.on_rx_line(flushed, tick_now));
                    if self.status != HilStatus::Running {
                        return actions;
                    }
                }
                actions.extend(self.check_timers(tick_now));
                actions
            }
        }
    }

    fn on_rx_line(&mut self, line: String, now: Instant) -> Vec<HilAction> {
        self.push_recent_line(line.clone());

        if let Some(matched_pattern) = self.find_matching_fault_pattern(&line) {
            let reason = HilFaultReason::FaultPatternMatched {
                iteration: self.current_iteration,
                step_index: self.current_step_index,
                pattern: matched_pattern,
                line,
            };
            return self.trigger_fault(reason, now, true);
        }

        let current_step = match self.config.steps.get(self.current_step_index) {
            Some(s) => s,
            None => return Vec::new(),
        };

        if let StepPhase::WaitingForGate = self.step_phase {
            if let StepGate::WaitForMatch { pattern, dwell_ms } = &current_step.gate {
                if contains_case_insensitive(&line, pattern) {
                    return self.on_gate_matched(*dwell_ms, now);
                }
            }
        }

        Vec::new()
    }

    fn on_matched_state(&mut self, state: String, now: Instant) -> Vec<HilAction> {
        let trimmed_state = state.trim().to_string();
        if self
            .config
            .fault_states
            .iter()
            .any(|fs| fs.trim().eq_ignore_ascii_case(&trimmed_state))
        {
            let reason = HilFaultReason::FaultStateEntered {
                iteration: self.current_iteration,
                step_index: self.current_step_index,
                state: trimmed_state,
            };
            return self.trigger_fault(reason, now, true);
        }

        let current_step = match self.config.steps.get(self.current_step_index) {
            Some(s) => s,
            None => return Vec::new(),
        };

        if let StepPhase::WaitingForGate = self.step_phase {
            if let StepGate::WaitForState {
                state: target,
                dwell_ms,
            } = &current_step.gate
            {
                if target.trim().eq_ignore_ascii_case(&trimmed_state) {
                    return self.on_gate_matched(*dwell_ms, now);
                }
            }
        }

        Vec::new()
    }

    fn on_gate_matched(&mut self, dwell_ms: u64, now: Instant) -> Vec<HilAction> {
        if dwell_ms == 0 {
            self.advance_step(now)
        } else {
            self.step_phase = StepPhase::Dwelling {
                entered_dwell_at: now,
            };
            Vec::new()
        }
    }

    fn check_timers(&mut self, now: Instant) -> Vec<HilAction> {
        let current_step = match self.config.steps.get(self.current_step_index) {
            Some(s) => s.clone(),
            None => return Vec::new(),
        };
        let step_start = self.step_started_at.unwrap_or(now);
        let step_elapsed_ms = now.saturating_duration_since(step_start).as_millis() as u64;

        match (self.step_phase, &current_step.gate) {
            (StepPhase::WaitingForGate, StepGate::FixedDelayMs(delay_ms)) => {
                if step_elapsed_ms >= *delay_ms {
                    return self.advance_step(now);
                }
            }
            (StepPhase::WaitingForGate, _) => {
                if step_elapsed_ms >= current_step.timeout_ms {
                    let reason = HilFaultReason::StepTimeout {
                        iteration: self.current_iteration,
                        step_index: self.current_step_index,
                        command: current_step.command,
                        expected: current_step.gate.describe(),
                        timeout_ms: current_step.timeout_ms,
                    };
                    return self.trigger_fault(reason, now, true);
                }
            }
            (StepPhase::Dwelling { entered_dwell_at }, gate) => {
                let required_dwell = match gate {
                    StepGate::WaitForState { dwell_ms, .. }
                    | StepGate::WaitForMatch { dwell_ms, .. } => *dwell_ms,
                    StepGate::FixedDelayMs(_) => 0,
                };
                let dwell_elapsed =
                    now.saturating_duration_since(entered_dwell_at).as_millis() as u64;
                if dwell_elapsed >= required_dwell {
                    return self.advance_step(now);
                }
            }
        }

        Vec::new()
    }

    fn advance_step(&mut self, now: Instant) -> Vec<HilAction> {
        if let Some(step_start) = self.step_started_at {
            let duration_ms = now.saturating_duration_since(step_start).as_millis() as u64;
            if let Some(stats) = self.step_stats.get_mut(self.current_step_index) {
                stats.record(duration_ms);
            }
        }
        self.passed_steps += 1;

        if self.current_step_index + 1 < self.config.steps.len() {
            self.current_step_index += 1;
            return self.dispatch_current_step(now);
        }

        self.passed_iterations += 1;
        if self.current_iteration >= self.config.iterations {
            self.status = HilStatus::Completed;
            self.ended_at = Some(now);
            return vec![HilAction::LogMessage(format!(
                "[HIL] PASSED: completed all {}/{} iterations ({} steps total) in {} ms",
                self.passed_iterations,
                self.config.iterations,
                self.passed_steps,
                self.elapsed_total_ms(now)
            ))];
        }

        self.current_iteration += 1;
        self.current_step_index = 0;
        self.dispatch_current_step(now)
    }

    fn dispatch_current_step(&mut self, now: Instant) -> Vec<HilAction> {
        self.step_started_at = Some(now);
        self.step_phase = StepPhase::WaitingForGate;

        let step = &self.config.steps[self.current_step_index];
        vec![HilAction::SendCommand {
            command: step.command.trim().to_string(),
            iteration: self.current_iteration,
            step_index: self.current_step_index,
        }]
    }

    fn trigger_fault(
        &mut self,
        reason: HilFaultReason,
        now: Instant,
        try_emergency_stop: bool,
    ) -> Vec<HilAction> {
        let summary = reason.to_string();
        self.status = HilStatus::Faulted;
        self.ended_at = Some(now);
        self.fault_reason = Some(reason);

        let mut actions = vec![HilAction::LogMessage(format!("[HIL FAULT] {}", summary))];
        if try_emergency_stop {
            if let Some(stop_cmd) = self.emergency_stop_cmd_trimmed() {
                actions.push(HilAction::SendEmergencyStop {
                    command: stop_cmd,
                    reason: summary,
                });
            }
        }
        actions
    }

    fn find_matching_fault_pattern(&self, line: &str) -> Option<String> {
        self.config
            .fault_patterns
            .iter()
            .find(|pat| {
                let p = pat.trim();
                !p.is_empty() && contains_case_insensitive(line, p)
            })
            .cloned()
    }

    fn emergency_stop_cmd_trimmed(&self) -> Option<String> {
        self.config
            .emergency_stop_cmd
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn push_recent_line(&mut self, line: String) {
        if self.recent_rx_lines.len() >= MAX_RECENT_RX_LINES {
            self.recent_rx_lines.pop_front();
        }
        self.recent_rx_lines.push_back(line);
    }

    fn elapsed_total_ms(&self, now: Instant) -> u64 {
        let Some(start) = self.started_at else {
            return 0;
        };
        let reference = self.ended_at.or(self.paused_at).unwrap_or(now);
        let raw_ms = reference.saturating_duration_since(start).as_millis() as u64;
        raw_ms.saturating_sub(self.paused_accumulated_ms)
    }

    /// Formats a plain-text diagnostic summary suitable for saving or copying on fault/pass.
    pub fn format_summary_report(&self, now: Instant) -> String {
        let snap = self.snapshot(now);
        let mut out = String::new();
        out.push_str("=== StakHAL HIL Endurance Report ===\n");
        out.push_str(&format!("Status: {}\n", snap.status.label()));
        out.push_str(&format!(
            "Iterations Completed: {}/{}\n",
            snap.passed_iterations, snap.total_iterations
        ));
        out.push_str(&format!("Steps Completed: {}\n", snap.passed_steps));
        out.push_str(&format!("Elapsed Time: {} ms\n", snap.elapsed_total_ms));

        if let Some(ref reason) = snap.fault_reason {
            out.push_str(&format!("Fault Reason: {}\n", reason));
        }

        out.push_str("\nStep Timing Stats:\n");
        for (idx, step) in self.config.steps.iter().enumerate() {
            let st = &snap.step_stats[idx];
            if st.completed_count > 0 {
                out.push_str(&format!(
                    "  Step {} [{} -> {}]: count={}, min={}ms, avg={:.1}ms, max={}ms\n",
                    idx + 1,
                    step.command,
                    step.gate.describe(),
                    st.completed_count,
                    st.min_ms,
                    st.avg_ms(),
                    st.max_ms
                ));
            } else {
                out.push_str(&format!(
                    "  Step {} [{} -> {}]: count=0\n",
                    idx + 1,
                    step.command,
                    step.gate.describe()
                ));
            }
        }

        if !snap.recent_rx_lines.is_empty() {
            out.push_str("\nLast Serial RX Lines:\n");
            for line in &snap.recent_rx_lines {
                out.push_str(&format!("  {}\n", line));
            }
        }
        out
    }
}

fn contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    let needle_trimmed = needle.trim();
    if needle_trimmed.is_empty() {
        return false;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&needle_trimmed.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sample_config(iterations: u32) -> HilConfig {
        HilConfig {
            iterations,
            steps: vec![
                HilStep::new(
                    "CAL",
                    StepGate::WaitForState {
                        state: "CAL".to_string(),
                        dwell_ms: 0,
                    },
                    1000,
                ),
                HilStep::new(
                    "GO",
                    StepGate::WaitForState {
                        state: "RUN".to_string(),
                        dwell_ms: 50,
                    },
                    1000,
                ),
                HilStep::new("RET", StepGate::FixedDelayMs(100), 500),
            ],
            ..HilConfig::default()
        }
    }

    #[test]
    fn test_start_validation_rejects_invalid_configs() {
        let now = Instant::now();
        let mut runner = HilRunner::new();

        let mut cfg = sample_config(0);
        assert!(runner.start(cfg.clone(), now).is_err());

        cfg.iterations = 5;
        cfg.steps.clear();
        assert!(runner.start(cfg, now).is_err());

        let bad_step = HilConfig {
            iterations: 2,
            steps: vec![HilStep::new("  ", StepGate::FixedDelayMs(10), 100)],
            ..HilConfig::default()
        };
        assert!(runner.start(bad_step, now).is_err());
    }

    #[test]
    fn test_multi_iteration_happy_path_and_timing_stats() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        let actions = runner.start(sample_config(2), t0).unwrap();

        assert_eq!(runner.status(), HilStatus::Running);
        assert!(actions.contains(&HilAction::SendCommand {
            command: "CAL".to_string(),
            iteration: 1,
            step_index: 0,
        }));

        // Iter 1 Step 0: WaitForState("CAL", dwell=0)
        let actions = runner.handle_event(
            HilEvent::MatchedState("CAL".to_string()),
            t0 + Duration::from_millis(20),
        );
        assert_eq!(
            actions,
            vec![HilAction::SendCommand {
                command: "GO".to_string(),
                iteration: 1,
                step_index: 1,
            }]
        );

        // Iter 1 Step 1: WaitForState("RUN", dwell=50ms)
        let actions = runner.handle_event(
            HilEvent::MatchedState("RUN".to_string()),
            t0 + Duration::from_millis(40),
        );
        assert!(
            actions.is_empty(),
            "Should wait 50ms dwell before sending RET"
        );

        let actions = runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(70)),
            t0 + Duration::from_millis(70),
        );
        assert!(actions.is_empty(), "30ms dwell elapsed < 50ms");

        let actions = runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(90)),
            t0 + Duration::from_millis(90),
        );
        assert_eq!(
            actions,
            vec![HilAction::SendCommand {
                command: "RET".to_string(),
                iteration: 1,
                step_index: 2,
            }]
        );

        // Iter 1 Step 2: FixedDelayMs(100)
        assert!(runner
            .handle_event(
                HilEvent::Tick(t0 + Duration::from_millis(189)),
                t0 + Duration::from_millis(189)
            )
            .is_empty());
        let actions = runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(190)),
            t0 + Duration::from_millis(190),
        );
        assert_eq!(
            actions,
            vec![HilAction::SendCommand {
                command: "CAL".to_string(),
                iteration: 2,
                step_index: 0,
            }]
        );

        // Iteration 2 fast completion
        runner.handle_event(
            HilEvent::MatchedState("CAL".to_string()),
            t0 + Duration::from_millis(220),
        );
        runner.handle_event(
            HilEvent::MatchedState("RUN".to_string()),
            t0 + Duration::from_millis(240),
        );
        runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(290)),
            t0 + Duration::from_millis(290),
        );
        let final_actions = runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(390)),
            t0 + Duration::from_millis(390),
        );

        assert_eq!(runner.status(), HilStatus::Completed);
        assert!(final_actions
            .iter()
            .any(|a| matches!(a, HilAction::LogMessage(m) if m.contains("PASSED"))));

        let snap = runner.snapshot(t0 + Duration::from_millis(450));
        assert_eq!(snap.passed_iterations, 2);
        assert_eq!(snap.passed_steps, 6);
        assert_eq!(snap.elapsed_total_ms, 390);
        // Step 0 timings: 20ms and 30ms
        assert_eq!(snap.step_stats[0].completed_count, 2);
        assert_eq!(snap.step_stats[0].min_ms, 20);
        assert_eq!(snap.step_stats[0].max_ms, 30);
        assert!((snap.step_stats[0].avg_ms() - 25.0).abs() < 0.01);
    }

    #[test]
    fn test_fault_pattern_halts_and_sends_emergency_stop() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(50), t0).unwrap();

        let actions = runner.push_serial_chunk(
            "MOTOR: OVERCURRENT trip\r\n",
            t0 + Duration::from_millis(15),
        );
        assert_eq!(runner.status(), HilStatus::Faulted);
        assert!(matches!(
            runner.fault_reason(),
            Some(HilFaultReason::FaultPatternMatched { pattern, .. }) if pattern == "OVERCURRENT"
        ));
        assert!(actions.iter().any(|a| matches!(
            a,
            HilAction::SendEmergencyStop { command, .. } if command == "STOP"
        )));

        // Further ticks or serial lines must do nothing once faulted.
        let follow = runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(5000)),
            t0 + Duration::from_millis(5000),
        );
        assert!(follow.is_empty());
    }

    #[test]
    fn test_fault_state_halts_immediately() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(10), t0).unwrap();

        let actions = runner.handle_event(
            HilEvent::MatchedState("FAULT".to_string()),
            t0 + Duration::from_millis(25),
        );
        assert_eq!(runner.status(), HilStatus::Faulted);
        assert!(matches!(
            runner.fault_reason(),
            Some(HilFaultReason::FaultStateEntered { state, .. }) if state == "FAULT"
        ));
        assert!(actions.iter().any(|a| matches!(
            a,
            HilAction::SendEmergencyStop { command, .. } if command == "STOP"
        )));
    }

    #[test]
    fn test_unexpected_boot_banner_halts_with_estop() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(10), t0).unwrap();

        let actions = runner.handle_event(
            HilEvent::BootBanner {
                hash: "deadbeef".to_string(),
                is_dirty: true,
            },
            t0 + Duration::from_millis(50),
        );
        assert_eq!(runner.status(), HilStatus::Faulted);
        assert!(matches!(
            runner.fault_reason(),
            Some(HilFaultReason::UnexpectedBootBanner {
                hash,
                is_dirty: true,
                ..
            }) if hash == "deadbeef"
        ));
        assert!(actions
            .iter()
            .any(|a| matches!(a, HilAction::SendEmergencyStop { .. })));
    }

    #[test]
    fn test_step_timeout_halts_with_estop() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(10), t0).unwrap();

        let actions = runner.handle_event(
            HilEvent::Tick(t0 + Duration::from_millis(1000)),
            t0 + Duration::from_millis(1000),
        );
        assert_eq!(runner.status(), HilStatus::Faulted);
        assert!(matches!(
            runner.fault_reason(),
            Some(HilFaultReason::StepTimeout {
                timeout_ms: 1000,
                ..
            })
        ));
        assert!(actions
            .iter()
            .any(|a| matches!(a, HilAction::SendEmergencyStop { .. })));
    }

    #[test]
    fn test_wait_for_match_and_chunked_serial_lines() {
        let t0 = Instant::now();
        let cfg = HilConfig {
            iterations: 1,
            steps: vec![HilStep::new(
                "PING",
                StepGate::WaitForMatch {
                    pattern: "PONG OK".to_string(),
                    dwell_ms: 0,
                },
                500,
            )],
            ..HilConfig::default()
        };
        let mut runner = HilRunner::new();
        runner.start(cfg, t0).unwrap();

        // Split across two USB CDC chunks without crashing or missing pattern.
        let a1 = runner.push_serial_chunk("RX: PON", t0 + Duration::from_millis(10));
        assert!(a1.is_empty());
        assert_eq!(runner.status(), HilStatus::Running);

        let a2 = runner.push_serial_chunk("G OK\r\n", t0 + Duration::from_millis(12));
        assert_eq!(runner.status(), HilStatus::Completed);
        assert!(a2
            .iter()
            .any(|a| matches!(a, HilAction::LogMessage(m) if m.contains("PASSED"))));
    }

    #[test]
    fn test_pause_resume_excludes_paused_duration_from_timeout() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(1), t0).unwrap();

        runner.pause(t0 + Duration::from_millis(200));
        assert_eq!(runner.status(), HilStatus::Paused);

        // Ticks while paused do not trip 1000ms timeout.
        assert!(runner
            .handle_event(
                HilEvent::Tick(t0 + Duration::from_millis(5000)),
                t0 + Duration::from_millis(5000)
            )
            .is_empty());
        assert_eq!(runner.status(), HilStatus::Paused);

        runner.resume(t0 + Duration::from_millis(5200));
        assert_eq!(runner.status(), HilStatus::Running);

        // Only 200ms of active runtime elapsed so far; still 800ms before timeout!
        assert!(runner
            .handle_event(
                HilEvent::Tick(t0 + Duration::from_millis(5900)),
                t0 + Duration::from_millis(5900)
            )
            .is_empty());
        assert_eq!(runner.status(), HilStatus::Running);

        // Completing the gate finishes normally.
        runner.handle_event(
            HilEvent::MatchedState("CAL".to_string()),
            t0 + Duration::from_millis(5950),
        );
        let snap = runner.snapshot(t0 + Duration::from_millis(5950));
        assert_eq!(snap.step_stats[0].min_ms, 950);
    }

    #[test]
    fn test_serial_disconnect_faults_without_sending_estop() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(5), t0).unwrap();

        let actions =
            runner.handle_event(HilEvent::SerialDisconnected, t0 + Duration::from_millis(30));
        assert_eq!(runner.status(), HilStatus::Faulted);
        assert!(matches!(
            runner.fault_reason(),
            Some(HilFaultReason::SerialDisconnected { .. })
        ));
        assert!(!actions
            .iter()
            .any(|a| matches!(a, HilAction::SendEmergencyStop { .. })));
    }

    #[test]
    fn test_manual_stop_sends_emergency_stop() {
        let t0 = Instant::now();
        let mut runner = HilRunner::new();
        runner.start(sample_config(5), t0).unwrap();

        let actions = runner.stop(t0 + Duration::from_millis(40), true);
        assert_eq!(runner.status(), HilStatus::Stopped);
        assert!(actions.iter().any(|a| matches!(
            a,
            HilAction::SendEmergencyStop { command, .. } if command == "STOP"
        )));
    }
}
