use crate::exec::traits::GpioBackend;
use crate::exec::types::{ExecError, GpioLevel};
use gpiocdev::line::Value;
use gpiocdev::Request;
use stakhal_core::adapter::LogicalLine;
use std::collections::HashMap;
use std::path::PathBuf;

/// Pin offset mapping from [`LogicalLine`] to chip line offsets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpioLineMap {
    pub boot0: Option<u32>,
    pub nrst: Option<u32>,
    pub motor_power: Option<u32>,
}

impl GpioLineMap {
    pub fn offset_for(&self, line: LogicalLine) -> Result<u32, ExecError> {
        let offset = match line {
            LogicalLine::Boot0 => self.boot0,
            LogicalLine::Nrst => self.nrst,
            LogicalLine::MotorPower => self.motor_power,
        };
        offset.ok_or_else(|| {
            ExecError::GpioError(format!("no GPIO line offset configured for {line:?}"))
        })
    }
}

#[derive(Debug)]
enum HeldRequest {
    Output(Request),
    /// Kept alive so the kernel continues holding the line as an explicit Hi-Z input.
    Input(#[allow(dead_code)] Request),
}

/// Real Linux GPIO character-device (`/dev/gpiochipN`) backend powered by `gpiocdev`.
#[derive(Debug)]
pub struct GpioCdevBackend {
    chip: PathBuf,
    lines: GpioLineMap,
    held: HashMap<LogicalLine, HeldRequest>,
}

impl GpioCdevBackend {
    pub fn new(chip: impl Into<PathBuf>, lines: GpioLineMap) -> Self {
        Self {
            chip: chip.into(),
            lines,
            held: HashMap::new(),
        }
    }

    pub fn from_chip_index(chip: u32, lines: GpioLineMap) -> Self {
        Self::new(format!("/dev/gpiochip{chip}"), lines)
    }
}

impl GpioBackend for GpioCdevBackend {
    fn drive(&mut self, line: LogicalLine, level: GpioLevel) -> Result<(), ExecError> {
        let offset = self.lines.offset_for(line)?;
        let val = match level {
            GpioLevel::Low => Value::Inactive,
            GpioLevel::High => Value::Active,
        };

        if let Some(HeldRequest::Output(req)) = self.held.get(&line) {
            return req.set_value(offset, val).map_err(|e| {
                ExecError::GpioError(format!(
                    "failed to set GPIO {line:?} (offset {offset}) to {level:?}: {e}"
                ))
            });
        }

        self.held.remove(&line);
        let req = Request::builder()
            .on_chip(&self.chip)
            .with_consumer("stakhal")
            .with_line(offset)
            .as_output(val)
            .request()
            .map_err(|e| {
                ExecError::GpioError(format!(
                    "failed to drive GPIO {line:?} (offset {offset} on {}): {e}",
                    self.chip.display()
                ))
            })?;
        self.held.insert(line, HeldRequest::Output(req));
        Ok(())
    }

    fn release_input(&mut self, line: LogicalLine) -> Result<(), ExecError> {
        let offset = self.lines.offset_for(line)?;
        if matches!(self.held.get(&line), Some(HeldRequest::Input(_))) {
            return Ok(());
        }
        self.held.remove(&line);
        let req = Request::builder()
            .on_chip(&self.chip)
            .with_consumer("stakhal")
            .with_line(offset)
            .as_input()
            .request()
            .map_err(|e| {
                ExecError::GpioError(format!(
                    "failed to release GPIO {line:?} (offset {offset} on {}) to input: {e}",
                    self.chip.display()
                ))
            })?;
        self.held.insert(line, HeldRequest::Input(req));
        Ok(())
    }
}
