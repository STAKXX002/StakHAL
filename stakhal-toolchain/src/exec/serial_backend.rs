use crate::exec::traits::SerialBackend;
use crate::exec::types::{ExecError, SerialSettings};
use serialport::{ClearBuffer, DataBits, Parity as SpParity, SerialPort, StopBits};
use stakhal_core::adapter::Parity;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

/// Real [`SerialBackend`] backed by the `serialport` crate (compiled with `default-features = false`,
/// avoiding `libudev`).
pub struct SerialportBackend {
    port: Option<Box<dyn SerialPort>>,
    rx_buf: Vec<u8>,
}

impl Default for SerialportBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialportBackend {
    pub fn new() -> Self {
        Self {
            port: None,
            rx_buf: Vec::new(),
        }
    }

    fn take_buffered_line(&mut self) -> Option<String> {
        let nl_pos = self.rx_buf.iter().position(|&b| b == b'\n')?;
        let line_bytes: Vec<u8> = self.rx_buf.drain(..=nl_pos).collect();
        Some(String::from_utf8_lossy(&line_bytes).into_owned())
    }
}

impl SerialBackend for SerialportBackend {
    fn open(&mut self, settings: &SerialSettings) -> Result<(), ExecError> {
        self.close()?;

        let data_bits = match settings.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            8 => DataBits::Eight,
            other => {
                return Err(ExecError::SerialError(format!(
                    "unsupported data_bits: {other}"
                )));
            }
        };
        let parity = match settings.parity {
            Parity::None => SpParity::None,
            Parity::Even => SpParity::Even,
            Parity::Odd => SpParity::Odd,
        };
        let stop_bits = match settings.stop_bits {
            1 => StopBits::One,
            2 => StopBits::Two,
            other => {
                return Err(ExecError::SerialError(format!(
                    "unsupported stop_bits: {other}"
                )));
            }
        };

        let port = serialport::new(&settings.port, settings.baud)
            .data_bits(data_bits)
            .parity(parity)
            .stop_bits(stop_bits)
            .timeout(Duration::from_millis(25))
            .open()
            .map_err(|e| {
                ExecError::SerialError(format!(
                    "failed to open serial port '{}': {e}",
                    settings.port
                ))
            })?;

        self.port = Some(port);
        self.rx_buf.clear();
        Ok(())
    }

    fn close(&mut self) -> Result<(), ExecError> {
        self.port = None;
        self.rx_buf.clear();
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), ExecError> {
        let port = self
            .port
            .as_mut()
            .ok_or_else(|| ExecError::SerialError("serial port is not open".to_string()))?;
        port.write_all(bytes)
            .map_err(|e| ExecError::SerialError(format!("serial write failed: {e}")))?;
        port.flush()
            .map_err(|e| ExecError::SerialError(format!("serial flush failed: {e}")))?;
        Ok(())
    }

    fn read_line(&mut self, timeout: Duration) -> Result<Option<String>, ExecError> {
        if let Some(line) = self.take_buffered_line() {
            return Ok(Some(line));
        }

        let deadline = Instant::now() + timeout;
        let mut chunk = [0u8; 256];

        loop {
            let port = self
                .port
                .as_mut()
                .ok_or_else(|| ExecError::SerialError("serial port is not open".to_string()))?;

            match port.read(&mut chunk) {
                Ok(n) if n > 0 => {
                    self.rx_buf.extend_from_slice(&chunk[..n]);
                    if let Some(line) = self.take_buffered_line() {
                        return Ok(Some(line));
                    }
                }
                Ok(_) => {}
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => {
                    return Err(ExecError::SerialError(format!("serial read failed: {e}")));
                }
            }

            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    fn drain(&mut self) -> Result<(), ExecError> {
        let port = self
            .port
            .as_mut()
            .ok_or_else(|| ExecError::SerialError("serial port is not open".to_string()))?;
        self.rx_buf.clear();
        let _ = port.clear(ClearBuffer::Input);

        // Give the MCU a brief window to emit any response to the opening flush newline, then drop it.
        let deadline = Instant::now() + Duration::from_millis(30);
        let mut junk = [0u8; 256];
        while Instant::now() < deadline {
            match port.read(&mut junk) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    break;
                }
                Err(_) => break,
            }
        }
        Ok(())
    }

    fn is_open(&self) -> bool {
        self.port.is_some()
    }
}
