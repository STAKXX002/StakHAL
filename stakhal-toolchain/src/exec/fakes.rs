#[cfg(feature = "uart-bootloader")]
use crate::exec::traits::GpioBackend;
use crate::exec::traits::{CommandRunner, SerialBackend};
use crate::exec::types::{
    CancelToken, CommandExitStatus, ExecError, GpioLevel, OutputStream, SerialSettings,
};
use stakhal_core::adapter::{CommandSpec, LogicalLine};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Shared call log allowing tests to assert exact cross-backend ordering.
pub type CallLog = Arc<Mutex<Vec<String>>>;

pub fn new_call_log() -> CallLog {
    Arc::new(Mutex::new(Vec::new()))
}

/// Scripted outcome for a single invocation of [`FakeCommandRunner`].
#[derive(Debug, Clone)]
pub enum FakeCommandResult {
    Exit {
        status: CommandExitStatus,
        stdout: Vec<String>,
        stderr: Vec<String>,
    },
    Timeout {
        stdout: Vec<String>,
        stderr: Vec<String>,
    },
    Error(ExecError),
    CancelTrigger,
}

impl FakeCommandResult {
    pub fn ok() -> Self {
        Self::Exit {
            status: CommandExitStatus::ok(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }

    pub fn fail(code: i32) -> Self {
        Self::Exit {
            status: CommandExitStatus::failed(Some(code)),
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }
}

/// In-memory fake [`CommandRunner`] recording calls and supporting per-call scripted results.
#[derive(Debug, Clone, Default)]
pub struct FakeCommandRunner {
    pub calls: Arc<Mutex<Vec<CommandSpec>>>,
    pub trace: Option<CallLog>,
    pub scripted: Arc<Mutex<VecDeque<FakeCommandResult>>>,
    pub fail_on_program: Arc<Mutex<BTreeMap<String, FakeCommandResult>>>,
}

impl FakeCommandRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_trace(trace: CallLog) -> Self {
        Self {
            trace: Some(trace),
            ..Self::default()
        }
    }

    pub fn push_result(&self, res: FakeCommandResult) {
        self.scripted.lock().unwrap().push_back(res);
    }

    pub fn set_program_result(&self, program: impl Into<String>, res: FakeCommandResult) {
        self.fail_on_program
            .lock()
            .unwrap()
            .insert(program.into(), res);
    }

    pub fn recorded_calls(&self) -> Vec<CommandSpec> {
        self.calls.lock().unwrap().clone()
    }
}

impl CommandRunner for FakeCommandRunner {
    fn run(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        on_line: &mut dyn FnMut(OutputStream, &str),
    ) -> Result<CommandExitStatus, ExecError> {
        if cancel.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        self.calls.lock().unwrap().push(spec.clone());
        if let Some(ref trace) = self.trace {
            trace
                .lock()
                .unwrap()
                .push(format!("cmd:{}", spec.display_command()));
        }

        let outcome = if let Some(next) = self.scripted.lock().unwrap().pop_front() {
            next
        } else if let Some(prog_res) = self.fail_on_program.lock().unwrap().get(&spec.program) {
            prog_res.clone()
        } else {
            FakeCommandResult::ok()
        };

        match outcome {
            FakeCommandResult::Exit {
                status,
                stdout,
                stderr,
            } => {
                for line in stdout {
                    on_line(OutputStream::Stdout, &line);
                }
                for line in stderr {
                    on_line(OutputStream::Stderr, &line);
                }
                Ok(status)
            }
            FakeCommandResult::Timeout { stdout, stderr } => {
                for line in stdout {
                    on_line(OutputStream::Stdout, &line);
                }
                for line in stderr {
                    on_line(OutputStream::Stderr, &line);
                }
                let timeout_ms = spec.timeout_s.unwrap_or(60) * 1000;
                Err(ExecError::StepTimeout {
                    step: spec.display_command(),
                    timeout_ms,
                })
            }
            FakeCommandResult::Error(err) => Err(err),
            FakeCommandResult::CancelTrigger => {
                cancel.cancel();
                Err(ExecError::Cancelled)
            }
        }
    }
}

/// In-memory fake [`SerialBackend`] with stray-byte simulation, TX recording, and fault injection.
#[derive(Debug, Default)]
pub struct FakeSerialBackend {
    pub open_settings: Option<SerialSettings>,
    pub tx_writes: Vec<Vec<u8>>,
    pub rx_queue: VecDeque<String>,
    pub rx_on_open: Vec<(usize, String)>,
    pub stale_before_drain: VecDeque<String>,
    pub trace: Option<CallLog>,
    pub fail_open: Option<String>,
    pub fail_open_on_call: Option<usize>,
    pub fail_close: Option<String>,
    pub fail_write_on_call: Option<usize>,
    pub fail_read_on_call: Option<usize>,
    open_count: usize,
    write_count: usize,
    read_count: usize,
}

impl FakeSerialBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_trace(trace: CallLog) -> Self {
        Self {
            trace: Some(trace),
            ..Self::default()
        }
    }

    pub fn push_rx_line(&mut self, line: impl Into<String>) {
        self.rx_queue.push_back(line.into());
    }

    pub fn push_rx_for_open(&mut self, open_number: usize, line: impl Into<String>) {
        self.rx_on_open.push((open_number, line.into()));
    }

    pub fn push_stale_line(&mut self, line: impl Into<String>) {
        self.stale_before_drain.push_back(line.into());
    }

    fn record(&self, msg: String) {
        if let Some(ref trace) = self.trace {
            trace.lock().unwrap().push(msg);
        }
    }
}

impl SerialBackend for FakeSerialBackend {
    fn open(&mut self, settings: &SerialSettings) -> Result<(), ExecError> {
        self.open_count += 1;
        self.record(format!("serial:open:{}:{}", settings.port, settings.baud));
        if self.fail_open_on_call == Some(self.open_count) {
            return Err(ExecError::SerialError("injected open failure".to_string()));
        }
        if let Some(ref msg) = self.fail_open {
            return Err(ExecError::SerialError(msg.clone()));
        }
        self.open_settings = Some(settings.clone());
        let open_num = self.open_count;
        for (n, line) in &self.rx_on_open {
            if *n == open_num {
                self.rx_queue.push_back(line.clone());
            }
        }
        Ok(())
    }

    fn close(&mut self) -> Result<(), ExecError> {
        self.record("serial:close".to_string());
        if let Some(ref msg) = self.fail_close {
            return Err(ExecError::SerialError(msg.clone()));
        }
        self.open_settings = None;
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), ExecError> {
        if self.open_settings.is_none() {
            return Err(ExecError::SerialError(
                "serial port is not open".to_string(),
            ));
        }
        self.write_count += 1;
        let text = String::from_utf8_lossy(bytes).to_string();
        self.record(format!("serial:write:{text:?}"));
        if self.fail_write_on_call == Some(self.write_count) {
            return Err(ExecError::SerialError("injected write failure".to_string()));
        }
        self.tx_writes.push(bytes.to_vec());
        Ok(())
    }

    fn read_line(&mut self, _timeout: Duration) -> Result<Option<String>, ExecError> {
        if self.open_settings.is_none() {
            return Err(ExecError::SerialError(
                "serial port is not open".to_string(),
            ));
        }
        self.read_count += 1;
        if self.fail_read_on_call == Some(self.read_count) {
            return Err(ExecError::SerialError("injected read failure".to_string()));
        }
        if let Some(stale) = self.stale_before_drain.pop_front() {
            self.record(format!("serial:read:{stale:?}"));
            return Ok(Some(stale));
        }
        let line = self.rx_queue.pop_front();
        if let Some(ref l) = line {
            self.record(format!("serial:read:{l:?}"));
        }
        Ok(line)
    }

    fn drain(&mut self) -> Result<(), ExecError> {
        if self.open_settings.is_none() {
            return Err(ExecError::SerialError(
                "serial port is not open".to_string(),
            ));
        }
        self.stale_before_drain.clear();
        self.record("serial:drain".to_string());
        Ok(())
    }

    fn is_open(&self) -> bool {
        self.open_settings.is_some()
    }
}

/// Recorded GPIO operation in [`FakeGpioBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpioOp {
    Drive(LogicalLine, GpioLevel),
    ReleaseInput(LogicalLine),
}

/// In-memory fake GPIO backend recording every drive/release call and supporting failure injection.
#[derive(Debug, Default)]
pub struct FakeGpioBackend {
    pub ops: Vec<GpioOp>,
    pub trace: Option<CallLog>,
    pub fail_on_call: Option<usize>,
    call_count: usize,
}

impl FakeGpioBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_trace(trace: CallLog) -> Self {
        Self {
            trace: Some(trace),
            ..Self::default()
        }
    }

    pub fn drive_line(&mut self, line: LogicalLine, level: GpioLevel) -> Result<(), ExecError> {
        self.call_count += 1;
        if let Some(ref trace) = self.trace {
            trace
                .lock()
                .unwrap()
                .push(format!("gpio:drive:{line:?}:{level:?}"));
        }
        if self.fail_on_call == Some(self.call_count) {
            return Err(ExecError::GpioError(
                "injected gpio drive failure".to_string(),
            ));
        }
        self.ops.push(GpioOp::Drive(line, level));
        Ok(())
    }

    pub fn release_line(&mut self, line: LogicalLine) -> Result<(), ExecError> {
        self.call_count += 1;
        if let Some(ref trace) = self.trace {
            trace.lock().unwrap().push(format!("gpio:release:{line:?}"));
        }
        if self.fail_on_call == Some(self.call_count) {
            return Err(ExecError::GpioError(
                "injected gpio release failure".to_string(),
            ));
        }
        self.ops.push(GpioOp::ReleaseInput(line));
        Ok(())
    }
}

#[cfg(feature = "uart-bootloader")]
impl GpioBackend for FakeGpioBackend {
    fn drive(&mut self, line: LogicalLine, level: GpioLevel) -> Result<(), ExecError> {
        self.drive_line(line, level)
    }

    fn release_input(&mut self, line: LogicalLine) -> Result<(), ExecError> {
        self.release_line(line)
    }
}
