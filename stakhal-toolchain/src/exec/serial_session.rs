use crate::exec::traits::SerialBackend;
use crate::exec::types::{
    CancelToken, EventSink, ExecError, ExecEvent, SerialDirection, SerialSettings,
};
use regex::Regex;
use std::time::{Duration, Instant};

/// Safe serial protocol helper enforcing LF-only line endings, opening newline+drain flush,
/// prefix matching, and the command allowlist.
pub struct SerialSession<'a> {
    backend: &'a mut dyn SerialBackend,
    allowlist: &'a [String],
}

impl<'a> SerialSession<'a> {
    /// Wrap an already-opened [`SerialBackend`] with the configured command allowlist.
    pub fn from_open(backend: &'a mut dyn SerialBackend, allowlist: &'a [String]) -> Self {
        Self { backend, allowlist }
    }

    /// Open `settings`, transmit a lone `"\n"`, and drain any stale/stray opening bytes
    /// before returning so the first real command is never corrupted.
    pub fn open(
        backend: &'a mut dyn SerialBackend,
        settings: &SerialSettings,
        allowlist: &'a [String],
    ) -> Result<Self, ExecError> {
        if backend.is_open() {
            backend.close()?;
        }
        backend.open(settings)?;
        // Bench-proven rule 4: opening the port can inject a stray byte; send lone "\n" and drain.
        backend.write(b"\n")?;
        backend.drain()?;
        Ok(Self { backend, allowlist })
    }

    /// Check `command` against `allowlist` and return the trimmed command token.
    pub fn check_allowed<'c>(&self, command: &'c str) -> Result<&'c str, ExecError> {
        let trimmed = command.trim();
        if trimmed.is_empty() || !self.allowlist.iter().any(|allowed| allowed == trimmed) {
            return Err(ExecError::CommandNotAllowed {
                command: command.to_string(),
            });
        }
        Ok(trimmed)
    }

    /// Send an allowlisted command terminated strictly with LF (`\n`, never `\r\n`).
    pub fn send_command(
        &mut self,
        command: &str,
        events: &mut dyn EventSink,
    ) -> Result<(), ExecError> {
        let trimmed = self.check_allowed(command)?;
        let payload = format!("{trimmed}\n");
        events.emit(ExecEvent::SerialLine {
            direction: SerialDirection::Tx,
            line: trimmed.to_string(),
        });
        self.backend.write(payload.as_bytes())
    }

    /// Repeatedly send an allowlisted command every `interval_ms` until an incoming line
    /// starts with `expect_prefix` or `timeout_ms` elapses.
    pub fn poll_command(
        &mut self,
        send: &str,
        expect_prefix: &str,
        timeout_ms: u32,
        interval_ms: u32,
        cancel: &CancelToken,
        events: &mut dyn EventSink,
    ) -> Result<String, ExecError> {
        self.poll_command_any_prefix(
            send,
            &[expect_prefix],
            timeout_ms,
            interval_ms,
            cancel,
            events,
        )
    }

    /// Repeatedly send an allowlisted command every `interval_ms` until an incoming line
    /// starts with any prefix in `expect_prefixes` or `timeout_ms` elapses.
    pub fn poll_command_any_prefix(
        &mut self,
        send: &str,
        expect_prefixes: &[&str],
        timeout_ms: u32,
        interval_ms: u32,
        cancel: &CancelToken,
        events: &mut dyn EventSink,
    ) -> Result<String, ExecError> {
        let _ = self.check_allowed(send)?;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let interval = Duration::from_millis(u64::from(interval_ms.max(1)));

        loop {
            if cancel.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            self.send_command(send, events)?;
            let attempt_end = Instant::now() + interval;

            while Instant::now() < attempt_end && Instant::now() < deadline {
                if cancel.is_cancelled() {
                    return Err(ExecError::Cancelled);
                }
                let wait = attempt_end
                    .min(deadline)
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(50));
                if let Some(line) = self.backend.read_line(wait)? {
                    let clean = line.trim_end_matches(&['\r', '\n'][..]).trim();
                    if clean.is_empty() {
                        continue;
                    }
                    events.emit(ExecEvent::SerialLine {
                        direction: SerialDirection::Rx,
                        line: clean.to_string(),
                    });
                    if expect_prefixes.iter().any(|p| clean.starts_with(p)) {
                        return Ok(clean.to_string());
                    }
                } else {
                    let rem = attempt_end
                        .min(deadline)
                        .saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    std::thread::sleep(rem.min(Duration::from_millis(10)));
                }
            }

            if Instant::now() >= deadline {
                return Err(ExecError::FirmwareUnresponsive {
                    command: send.to_string(),
                    timeout_ms: u64::from(timeout_ms),
                });
            }
        }
    }

    /// Wait for an incoming line matching regex `pattern` within `timeout_ms`.
    pub fn expect_serial(
        &mut self,
        pattern: &str,
        timeout_ms: u32,
        cancel: &CancelToken,
        events: &mut dyn EventSink,
    ) -> Result<String, ExecError> {
        let re = Regex::new(pattern)
            .map_err(|e| ExecError::SerialError(format!("invalid regex '{pattern}': {e}")))?;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));

        while Instant::now() < deadline {
            if cancel.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            if let Some(line) = self.backend.read_line(wait)? {
                let clean = line.trim_end_matches(&['\r', '\n'][..]).trim();
                events.emit(ExecEvent::SerialLine {
                    direction: SerialDirection::Rx,
                    line: clean.to_string(),
                });
                if re.is_match(clean) {
                    return Ok(clean.to_string());
                }
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        Err(ExecError::StepTimeout {
            step: format!("ExpectSerial({pattern})"),
            timeout_ms: u64::from(timeout_ms),
        })
    }

    pub fn close(&mut self) -> Result<(), ExecError> {
        if self.backend.is_open() {
            self.backend.close()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::fakes::FakeSerialBackend;
    use crate::exec::types::{default_serial_allowlist, VecEventSink};
    use stakhal_core::adapter::Parity;

    fn test_settings() -> SerialSettings {
        SerialSettings {
            port: "/dev/serial0".to_string(),
            baud: 115200,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: 1,
        }
    }

    #[test]
    fn open_sends_lone_newline_and_drains_stray_bytes_before_first_command() {
        let mut backend = FakeSerialBackend::new();
        backend.push_stale_line("\x00GARBAGE_OPEN_BYTE\n");
        backend.push_stale_line("UNKNOWN\n");
        backend.push_rx_line("LOG: boot msg\n");
        backend.push_rx_line("AA_BUILD: v1.2.3\n");

        let allow = default_serial_allowlist();
        let mut sink = VecEventSink::default();
        let cancel = CancelToken::new();

        let mut session = SerialSession::open(&mut backend, &test_settings(), &allow).unwrap();
        let reply = session
            .poll_command("BUILD", "AA_BUILD:", 500, 50, &cancel, &mut sink)
            .unwrap();

        assert_eq!(reply, "AA_BUILD: v1.2.3");
        // Stale bytes were cleared during open drain; next read saw LOG then AA_BUILD.
        assert!(backend.stale_before_drain.is_empty());
        // First TX was lone "\n", second TX was "BUILD\n" (no \r!)
        assert_eq!(backend.tx_writes[0], b"\n");
        assert_eq!(backend.tx_writes[1], b"BUILD\n");
    }

    #[test]
    fn disallowed_commands_fail_with_command_not_allowed() {
        let mut backend = FakeSerialBackend::new();
        let allow = default_serial_allowlist();
        let mut sink = VecEventSink::default();
        let cancel = CancelToken::new();

        {
            let mut session = SerialSession::open(&mut backend, &test_settings(), &allow).unwrap();

            for bad in ["OPEN", "CLOSE", "ON", "OFF", "RST", "ZERO", "GO", "CAL", ""] {
                assert_eq!(
                    session.send_command(bad, &mut sink),
                    Err(ExecError::CommandNotAllowed {
                        command: bad.to_string()
                    })
                );
                assert_eq!(
                    session.poll_command(bad, "OK", 100, 20, &cancel, &mut sink),
                    Err(ExecError::CommandNotAllowed {
                        command: bad.to_string()
                    })
                );
            }
        }

        // Only the open flush "\n" should ever have been written
        assert_eq!(backend.tx_writes, vec![b"\n".to_vec()]);

        {
            let mut session = SerialSession::from_open(&mut backend, &allow);
            for ok in ["STOP", "BUILD", "STAGE", "POS"] {
                session.send_command(ok, &mut sink).unwrap();
            }
        }
        assert_eq!(
            backend.tx_writes,
            vec![
                b"\n".to_vec(),
                b"STOP\n".to_vec(),
                b"BUILD\n".to_vec(),
                b"STAGE\n".to_vec(),
                b"POS\n".to_vec(),
            ]
        );
    }

    #[test]
    fn poll_command_times_out_with_firmware_unresponsive() {
        let mut backend = FakeSerialBackend::new();
        backend.push_rx_line("UNKNOWN\n");
        let allow = default_serial_allowlist();
        let mut sink = VecEventSink::default();
        let cancel = CancelToken::new();

        let mut session = SerialSession::open(&mut backend, &test_settings(), &allow).unwrap();
        let err = session
            .poll_command("BUILD", "AA_BUILD:", 60, 20, &cancel, &mut sink)
            .unwrap_err();
        assert_eq!(
            err,
            ExecError::FirmwareUnresponsive {
                command: "BUILD".to_string(),
                timeout_ms: 60
            }
        );
    }
}
