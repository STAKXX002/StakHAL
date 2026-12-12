use crate::adapter::plans::{FlashPlan, GpioAction, LogicalLine, Step};

/// Typed validation errors for pure-data `FlashPlan` checks.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    #[error("flash plan step list must not be empty")]
    EmptySteps,
    #[error("flash plan drives Boot0 high without a cleanup step driving Boot0 low")]
    Boot0HighWithoutCleanupLow,
    #[error("flash plan must never drive Nrst high (found in {})", if *.in_cleanup { "cleanup" } else { "steps" })]
    NrstDrivenHigh { in_cleanup: bool },
    #[error("ExpectSerial pattern '{pattern}' is not a valid regex: {reason}")]
    InvalidRegex { pattern: String, reason: String },
    #[error("ExpectSerial step for pattern '{pattern}' must have a non-zero timeout")]
    ZeroTimeout { pattern: String },
}

/// Validate regex pattern syntax without adding a runtime regex crate dependency.
///
/// Checks empty patterns, escape sequences, balanced `(...)` groups and `[...]` classes,
/// quantifier targets, and `{min,max}` bounds.
pub fn validate_regex_pattern(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Err("pattern must not be empty".to_string());
    }

    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut prev_can_quantify = false;
    let mut group_can_end_empty: Vec<bool> = Vec::new();

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\\' => {
                if i + 1 >= chars.len() {
                    return Err("trailing escape backslash".to_string());
                }
                i += 2;
                prev_can_quantify = true;
                continue;
            }
            '[' => {
                i += 1;
                if i < chars.len() && chars[i] == '^' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == ']' {
                    // Literal ']' at start of character class
                    i += 1;
                }
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\\' {
                        if i + 1 >= chars.len() {
                            return Err("trailing backslash inside character class".to_string());
                        }
                        i += 2;
                        continue;
                    }
                    if chars[i] == ']' {
                        closed = true;
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return Err("unclosed character class '['".to_string());
                }
                prev_can_quantify = true;
                continue;
            }
            '(' => {
                paren_depth += 1;
                group_can_end_empty.push(true);
                prev_can_quantify = false;
                // Handle non-capturing/lookaround header `(?...)`
                if i + 1 < chars.len() && chars[i + 1] == '?' {
                    if i + 2 >= chars.len() {
                        return Err("incomplete group modifier '(?'".to_string());
                    }
                    if chars[i + 2] == ':' {
                        i += 3;
                        continue;
                    }
                }
                i += 1;
                continue;
            }
            ')' => {
                if paren_depth == 0 {
                    return Err("unmatched closing ')'".to_string());
                }
                paren_depth -= 1;
                group_can_end_empty.pop();
                prev_can_quantify = true;
                i += 1;
                continue;
            }
            '|' => {
                prev_can_quantify = false;
                i += 1;
                continue;
            }
            '*' | '+' | '?' => {
                if !prev_can_quantify {
                    return Err(format!("nothing to repeat before '{ch}'"));
                }
                // Optional lazy '?' modifier
                if i + 1 < chars.len() && chars[i + 1] == '?' {
                    i += 2;
                } else {
                    i += 1;
                }
                prev_can_quantify = false;
                continue;
            }
            '{' => {
                if !prev_can_quantify {
                    return Err("nothing to repeat before '{'".to_string());
                }
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
                if end >= chars.len() {
                    return Err("unclosed repetition brace '{'".to_string());
                }
                let inner: String = chars[start..end].iter().collect();
                validate_repetition_bounds(&inner)?;
                i = end + 1;
                if i < chars.len() && chars[i] == '?' {
                    i += 1;
                }
                prev_can_quantify = false;
                continue;
            }
            '^' | '$' => {
                prev_can_quantify = false;
                i += 1;
                continue;
            }
            _ => {
                prev_can_quantify = true;
                i += 1;
            }
        }
    }

    if paren_depth > 0 {
        return Err("unclosed group '('".to_string());
    }

    Ok(())
}

fn validate_repetition_bounds(inner: &str) -> Result<(), String> {
    if inner.is_empty() {
        return Err("empty repetition bounds '{}'".to_string());
    }
    if let Some((min_s, max_s)) = inner.split_once(',') {
        let min: u64 = min_s
            .parse()
            .map_err(|_| format!("invalid repetition lower bound '{min_s}'"))?;
        if !max_s.is_empty() {
            let max: u64 = max_s
                .parse()
                .map_err(|_| format!("invalid repetition upper bound '{max_s}'"))?;
            if max < min {
                return Err(format!(
                    "repetition range out of order: min {min} > max {max}"
                ));
            }
        }
    } else {
        let _: u64 = inner
            .parse()
            .map_err(|_| format!("invalid repetition count '{inner}'"))?;
    }
    Ok(())
}

fn validate_step(step: &Step, in_cleanup: bool) -> Result<(), PlanError> {
    match step {
        Step::Gpio {
            line: LogicalLine::Nrst,
            action: GpioAction::DriveHigh,
        } => Err(PlanError::NrstDrivenHigh { in_cleanup }),
        Step::ExpectSerial {
            pattern,
            timeout_ms,
        } => {
            if *timeout_ms == 0 {
                return Err(PlanError::ZeroTimeout {
                    pattern: pattern.clone(),
                });
            }
            validate_regex_pattern(pattern).map_err(|reason| PlanError::InvalidRegex {
                pattern: pattern.clone(),
                reason,
            })
        }
        _ => Ok(()),
    }
}

/// Validate safety and structural invariants of a `FlashPlan`.
///
/// Rules enforced:
/// - `steps` must not be empty.
/// - Any plan that drives `Boot0` high in `steps` must include a `cleanup` step driving `Boot0` low.
/// - `Nrst` is never driven high (`DriveLow` or `ReleaseInput` only).
/// - Every `ExpectSerial` has a valid regex pattern and non-zero timeout.
pub fn validate_flash_plan(plan: &FlashPlan) -> Result<(), PlanError> {
    if plan.steps.is_empty() {
        return Err(PlanError::EmptySteps);
    }

    let mut drives_boot0_high = false;
    for step in &plan.steps {
        validate_step(step, false)?;
        if matches!(
            step,
            Step::Gpio {
                line: LogicalLine::Boot0,
                action: GpioAction::DriveHigh,
            }
        ) {
            drives_boot0_high = true;
        }
    }

    let mut cleanup_drives_boot0_low = false;
    for step in &plan.cleanup {
        validate_step(step, true)?;
        if matches!(
            step,
            Step::Gpio {
                line: LogicalLine::Boot0,
                action: GpioAction::DriveLow,
            }
        ) {
            cleanup_drives_boot0_low = true;
        }
    }

    if drives_boot0_high && !cleanup_drives_boot0_low {
        return Err(PlanError::Boot0HighWithoutCleanupLow);
    }

    Ok(())
}
