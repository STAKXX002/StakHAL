#[cfg(feature = "uart-bootloader")]
use crate::exec::types::GpioLevel;
use crate::exec::types::{CancelToken, CommandExitStatus, ExecError, OutputStream, SerialSettings};
use stakhal_core::adapter::CommandSpec;
#[cfg(feature = "uart-bootloader")]
use stakhal_core::adapter::LogicalLine;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Split raw command output chunks on both `\r` and `\n`, dropping empty terminators
/// so progress updates from tools like `st-flash` and `stm32flash` arrive line-by-line.
pub fn split_command_output_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\r', '\n']).filter(|s| !s.is_empty())
}

fn stream_cr_lf_lines<R: Read>(
    mut reader: R,
    stream: OutputStream,
    tx: mpsc::Sender<(OutputStream, String)>,
) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut last_was_cr = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => {
                if !buf.is_empty() {
                    let _ = tx.send((stream, String::from_utf8_lossy(&buf).into_owned()));
                }
                break;
            }
            Ok(n) => {
                for &b in &chunk[..n] {
                    if b == b'\r' {
                        if !buf.is_empty() {
                            let _ = tx.send((stream, String::from_utf8_lossy(&buf).into_owned()));
                            buf.clear();
                        }
                        last_was_cr = true;
                    } else if b == b'\n' {
                        if last_was_cr && buf.is_empty() {
                            last_was_cr = false;
                            continue;
                        }
                        last_was_cr = false;
                        if !buf.is_empty() {
                            let _ = tx.send((stream, String::from_utf8_lossy(&buf).into_owned()));
                            buf.clear();
                        }
                    } else {
                        last_was_cr = false;
                        buf.push(b);
                    }
                }
            }
            Err(_) => break,
        }
    }
}

/// Executes external host commands (`st-flash`, `openocd`, `stm32flash`, hooks).
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        on_line: &mut dyn FnMut(OutputStream, &str),
    ) -> Result<CommandExitStatus, ExecError>;
}

/// Low-level serial port transport used by `SerialSession` and the plan executor.
pub trait SerialBackend: Send {
    fn open(&mut self, settings: &SerialSettings) -> Result<(), ExecError>;
    fn close(&mut self) -> Result<(), ExecError>;
    fn write(&mut self, bytes: &[u8]) -> Result<(), ExecError>;
    fn read_line(&mut self, timeout: Duration) -> Result<Option<String>, ExecError>;
    fn drain(&mut self) -> Result<(), ExecError>;
    fn is_open(&self) -> bool;
}

/// Low-level GPIO line controller (available only with the `uart-bootloader` feature).
#[cfg(feature = "uart-bootloader")]
pub trait GpioBackend: Send {
    fn drive(&mut self, line: LogicalLine, level: GpioLevel) -> Result<(), ExecError>;
    fn release_input(&mut self, line: LogicalLine) -> Result<(), ExecError>;
}

/// Real OS process runner implementing [`CommandRunner`] with timeout & cancellation killing.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealCommandRunner;

impl CommandRunner for RealCommandRunner {
    fn run(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        on_line: &mut dyn FnMut(OutputStream, &str),
    ) -> Result<CommandExitStatus, ExecError> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(|e| ExecError::CommandFailed {
            program: spec.program.clone(),
            code: None,
            message: format!("failed to spawn '{}': {e}", spec.program),
        })?;

        let (tx, rx) = mpsc::channel::<(OutputStream, String)>();
        let stdout_handle = child.stdout.take().map(|out| {
            let tx_out = tx.clone();
            thread::spawn(move || stream_cr_lf_lines(out, OutputStream::Stdout, tx_out))
        });
        let stderr_handle = child.stderr.take().map(|err| {
            let tx_err = tx.clone();
            thread::spawn(move || stream_cr_lf_lines(err, OutputStream::Stderr, tx_err))
        });
        drop(tx);

        let started = Instant::now();
        let timeout = spec.timeout_s.map(Duration::from_secs);

        let status = loop {
            while let Ok((stream, line)) = rx.try_recv() {
                on_line(stream, &line);
            }

            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                while let Ok((stream, line)) = rx.try_recv() {
                    on_line(stream, &line);
                }
                return Err(ExecError::Cancelled);
            }

            if let Some(limit) = timeout {
                if started.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    while let Ok((stream, line)) = rx.try_recv() {
                        on_line(stream, &line);
                    }
                    return Err(ExecError::StepTimeout {
                        step: spec.display_command(),
                        timeout_ms: limit.as_millis() as u64,
                    });
                }
            }

            match child.try_wait() {
                Ok(Some(st)) => {
                    break st;
                }
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                Err(e) => {
                    let _ = child.kill();
                    return Err(ExecError::Io(format!("wait failed: {e}")));
                }
            }
        };

        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }
        while let Ok((stream, line)) = rx.try_recv() {
            on_line(stream, &line);
        }

        Ok(CommandExitStatus {
            success: status.success(),
            code: status.code(),
        })
    }
}
