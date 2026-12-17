#[cfg(feature = "serial")]
use serialport::{available_ports, SerialPortType};
#[cfg(feature = "serial")]
use std::io::{Read, Write};
use std::sync::mpsc::Sender;
#[cfg(feature = "serial")]
use std::sync::mpsc::{channel, Receiver};
#[cfg(any(feature = "serial", test))]
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
#[cfg(feature = "serial")]
use std::thread;
use std::time::Duration;

pub const SERIAL_RX_CHANNEL_CAPACITY: usize = 512;

pub const COMMON_BAUD_RATES: &[u32] = &[9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPortInfo {
    pub port_name: String,
    pub display_name: String,
    pub is_usb: bool,
}

#[derive(Debug, Clone)]
pub enum SerialRxEvent {
    Connected { port_name: String, baud_rate: u32 },
    Data(String),
    Disconnected,
    Error(String),
}

pub enum SerialTxCommand {
    Send(String),
    Disconnect,
}

pub struct ActiveSerialSession {
    #[allow(dead_code)]
    pub port_name: String,
    #[allow(dead_code)]
    pub baud_rate: u32,
    pub tx_cmd: Sender<SerialTxCommand>,
}

/// Enumerate available serial ports on the host system.
/// USB serial ports (e.g. ST-Link VCP /dev/ttyACM*, /dev/ttyUSB*) are sorted first.
#[cfg(feature = "serial")]
pub fn enumerate_serial_ports() -> Vec<SerialPortInfo> {
    let mut result = Vec::new();

    if let Ok(ports) = available_ports() {
        for p in ports {
            let port_name = p.port_name.clone();
            let mut is_usb = false;
            let display_name = match p.port_type {
                SerialPortType::UsbPort(info) => {
                    is_usb = true;
                    let mut parts = Vec::new();
                    if let Some(prod) = info.product {
                        parts.push(prod);
                    } else if let Some(mfg) = info.manufacturer {
                        parts.push(mfg);
                    }
                    if parts.is_empty() {
                        format!("{} (USB Serial)", port_name)
                    } else {
                        format!("{} ({})", port_name, parts.join(" - "))
                    }
                }
                SerialPortType::PciPort => format!("{} (PCI)", port_name),
                SerialPortType::BluetoothPort => format!("{} (Bluetooth)", port_name),
                SerialPortType::Unknown => port_name.clone(),
            };

            result.push(SerialPortInfo {
                port_name,
                display_name,
                is_usb,
            });
        }
    }

    // Sort so USB/ACM ports appear first
    result.sort_by(|a, b| {
        let a_score = if a.is_usb || a.port_name.contains("ACM") || a.port_name.contains("USB") {
            0
        } else {
            1
        };
        let b_score = if b.is_usb || b.port_name.contains("ACM") || b.port_name.contains("USB") {
            0
        } else {
            1
        };
        a_score
            .cmp(&b_score)
            .then_with(|| a.port_name.cmp(&b.port_name))
    });

    result
}

/// Decode valid UTF-8 prefix from `bytes`.
/// When `flush_incomplete` is false, valid-but-incomplete trailing UTF-8 bytes
/// (`error_len() == None`) stay in `bytes` so the next chunk can complete the character.
fn decode_utf8_chunk(bytes: &mut Vec<u8>, flush_incomplete: bool) -> String {
    let mut out = String::new();
    let mut offset = 0;

    while offset < bytes.len() {
        match std::str::from_utf8(&bytes[offset..]) {
            Ok(valid) => {
                out.push_str(valid);
                offset = bytes.len();
            }
            Err(err) => {
                let valid_end = offset + err.valid_up_to();
                if valid_end > offset {
                    let valid = std::str::from_utf8(&bytes[offset..valid_end])
                        .expect("valid UTF-8 prefix up to valid_up_to");
                    out.push_str(valid);
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        offset = valid_end + bad_len;
                    }
                    None => {
                        if flush_incomplete {
                            out.push('\u{FFFD}');
                            offset = bytes.len();
                        } else {
                            offset = valid_end;
                            break;
                        }
                    }
                }
            }
        }
    }

    bytes.drain(..offset);
    out
}

/// Processes incoming serial bytes, extracting full lines terminated by '\n' and flushing partial
/// valid UTF-8 chunks on timeout while preserving incomplete trailing multi-byte sequences.
pub fn process_incoming_bytes(
    byte_buffer: &mut Vec<u8>,
    new_bytes: &[u8],
    is_timeout: bool,
    elapsed_since_last: Duration,
) -> Vec<String> {
    let mut emitted = Vec::new();
    byte_buffer.extend_from_slice(new_bytes);

    while let Some(nl_pos) = byte_buffer.iter().position(|&b| b == b'\n') {
        let mut line_bytes: Vec<u8> = byte_buffer.drain(..=nl_pos).collect();
        let raw = decode_utf8_chunk(&mut line_bytes, true);
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        emitted.push(normalized);
    }

    if is_timeout && !byte_buffer.is_empty() && elapsed_since_last >= Duration::from_millis(40) {
        let raw = decode_utf8_chunk(byte_buffer, false);
        if !raw.is_empty() {
            let normalized = raw.replace("\r\n", "\n").replace('\r', "");
            if !normalized.is_empty() {
                emitted.push(normalized);
            }
        }
    }

    emitted
}

/// Enqueue an RX data line on a bounded channel without blocking the serial worker thread.
/// When the channel is full, incoming lines are dropped and counted until space frees up,
/// at which point a single summary line is emitted before continuing.
#[cfg(any(feature = "serial", test))]
pub(crate) fn send_rx_data_nonblocking(
    event_tx: &SyncSender<SerialRxEvent>,
    line: String,
    dropped_lines: &mut usize,
) -> bool {
    if *dropped_lines > 0 {
        let notice = format!(
            "[SERIAL] Dropped {} RX line(s) (channel full).\n",
            *dropped_lines
        );
        match event_tx.try_send(SerialRxEvent::Data(notice)) {
            Ok(()) => *dropped_lines = 0,
            Err(TrySendError::Full(_)) => {
                *dropped_lines += 1;
                return false;
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
    }

    match event_tx.try_send(SerialRxEvent::Data(line)) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            *dropped_lines += 1;
            false
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// Connects to a serial port in a background worker thread.
/// Returns the session handle (for sending commands) and a bounded event receiver.
#[cfg(feature = "serial")]
pub fn spawn_serial_connection(
    port_name: String,
    baud_rate: u32,
) -> Result<(ActiveSerialSession, Receiver<SerialRxEvent>), String> {
    let (event_tx, event_rx) = sync_channel(SERIAL_RX_CHANNEL_CAPACITY);
    let (cmd_tx, cmd_rx) = channel();

    let port_res = serialport::new(&port_name, baud_rate)
        .timeout(Duration::from_millis(50))
        .open();

    let mut port = match port_res {
        Ok(p) => p,
        Err(e) => return Err(format!("Failed to open port {}: {}", port_name, e)),
    };

    let session = ActiveSerialSession {
        port_name: port_name.clone(),
        baud_rate,
        tx_cmd: cmd_tx,
    };

    thread::spawn(move || {
        event_tx
            .send(SerialRxEvent::Connected {
                port_name: port_name.clone(),
                baud_rate,
            })
            .ok();

        let mut buf = [0u8; 1024];
        let mut byte_buffer = Vec::new();
        let mut last_rx_instant = std::time::Instant::now();
        let mut running = true;
        let mut dropped_rx_lines: usize = 0;

        while running {
            // Process outgoing commands from UI
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    SerialTxCommand::Send(text) => {
                        if let Err(e) = port.write_all(text.as_bytes()) {
                            event_tx
                                .send(SerialRxEvent::Error(format!("Tx error: {}", e)))
                                .ok();
                        } else {
                            let _ = port.flush();
                        }
                    }
                    SerialTxCommand::Disconnect => {
                        running = false;
                        break;
                    }
                }
            }

            if !running {
                break;
            }

            // Read incoming bytes
            match port.read(&mut buf) {
                Ok(n) if n > 0 => {
                    last_rx_instant = std::time::Instant::now();
                    let lines =
                        process_incoming_bytes(&mut byte_buffer, &buf[..n], false, Duration::ZERO);
                    for line in lines {
                        send_rx_data_nonblocking(&event_tx, line, &mut dropped_rx_lines);
                    }
                }
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    let lines = process_incoming_bytes(
                        &mut byte_buffer,
                        &[],
                        true,
                        last_rx_instant.elapsed(),
                    );
                    for line in lines {
                        send_rx_data_nonblocking(&event_tx, line, &mut dropped_rx_lines);
                    }
                }
                Err(e) => {
                    let lines =
                        process_incoming_bytes(&mut byte_buffer, &[], true, Duration::from_secs(1));
                    for line in lines {
                        send_rx_data_nonblocking(&event_tx, line, &mut dropped_rx_lines);
                    }
                    event_tx
                        .send(SerialRxEvent::Error(format!("Rx error: {}", e)))
                        .ok();
                    break;
                }
            }
        }

        event_tx.send(SerialRxEvent::Disconnected).ok();
    });

    Ok((session, event_rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_common_baud_rates_contain_standard_values() {
        assert!(COMMON_BAUD_RATES.contains(&9600));
        assert!(COMMON_BAUD_RATES.contains(&115200));
        assert!(COMMON_BAUD_RATES.contains(&921600));
    }

    #[cfg(feature = "serial")]
    #[test]
    fn test_enumerate_ports_executes_without_panic() {
        let ports = enumerate_serial_ports();
        // Just verify it returns a vector and doesn't crash
        println!("Enumerated {} serial ports", ports.len());
    }

    #[test]
    fn test_process_incoming_bytes_complete_lines() {
        let mut buf = Vec::new();
        let input = b"Hello STM32\r\nPosition: 120\r\n";
        let lines = process_incoming_bytes(&mut buf, input, false, Duration::ZERO);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "Hello STM32\n");
        assert_eq!(lines[1], "Position: 120\n");
        assert!(buf.is_empty());
    }

    #[test]
    fn test_process_incoming_bytes_partial_lines_accumulate() {
        let mut buf = Vec::new();
        let chunk1 = b"Partial ";
        let lines1 = process_incoming_bytes(&mut buf, chunk1, false, Duration::ZERO);
        assert!(lines1.is_empty());
        assert_eq!(buf, b"Partial ");

        let chunk2 = b"command message\r\n";
        let lines2 = process_incoming_bytes(&mut buf, chunk2, false, Duration::ZERO);
        assert_eq!(lines2.len(), 1);
        assert_eq!(lines2[0], "Partial command message\n");
        assert!(buf.is_empty());
    }

    #[test]
    fn test_process_incoming_bytes_timeout_flush() {
        let mut buf = Vec::new();
        let prompt = b"STM32> ";
        let lines1 = process_incoming_bytes(&mut buf, prompt, false, Duration::ZERO);
        assert!(lines1.is_empty());

        // Timeout flush after 50ms
        let lines2 = process_incoming_bytes(&mut buf, &[], true, Duration::from_millis(50));
        assert_eq!(lines2.len(), 1);
        assert_eq!(lines2[0], "STM32> ");
        assert!(buf.is_empty());
    }

    #[test]
    fn test_process_incoming_bytes_carries_partial_utf8_across_chunks() {
        // 1. Split 2-byte UTF-8 sequence '°' (0xC2 0xB0) across two chunks with a timeout flush in between
        let mut buf = Vec::new();
        let lines1 =
            process_incoming_bytes(&mut buf, b"Temp=25\xC2", true, Duration::from_millis(50));
        assert_eq!(lines1, vec!["Temp=25"]);
        assert_eq!(buf, vec![0xC2]);

        let lines2 = process_incoming_bytes(&mut buf, b"\xB0C\r\n", false, Duration::ZERO);
        assert_eq!(lines2, vec!["°C\n"]);
        assert!(buf.is_empty());

        // 2. Split 4-byte emoji '🦀' (0xF0 0x9F 0xA6 0x80) across two timeout flushes
        let lines_emoji_1 =
            process_incoming_bytes(&mut buf, b"\xF0\x9F", true, Duration::from_millis(50));
        assert!(lines_emoji_1.is_empty());
        assert_eq!(buf, vec![0xF0, 0x9F]);

        let lines_emoji_2 =
            process_incoming_bytes(&mut buf, b"\xA6\x80", true, Duration::from_millis(50));
        assert_eq!(lines_emoji_2, vec!["🦀"]);
        assert!(buf.is_empty());

        // 3. Invalid UTF-8 byte followed by valid text emits replacement char rather than wedging
        let lines_invalid = process_incoming_bytes(&mut buf, b"ok\xFFend\n", false, Duration::ZERO);
        assert_eq!(lines_invalid, vec!["ok\u{FFFD}end\n"]);
        assert!(buf.is_empty());
    }

    #[test]
    fn test_bounded_rx_channel_drops_excess_data_without_blocking() {
        let (tx, rx) = sync_channel(4);
        let mut dropped = 0usize;

        for idx in 0..10 {
            let queued = send_rx_data_nonblocking(&tx, format!("line-{idx}\n"), &mut dropped);
            assert_eq!(queued, idx < 4);
        }
        assert_eq!(dropped, 6);

        let drained: Vec<String> = (0..4)
            .filter_map(|_| match rx.try_recv() {
                Ok(SerialRxEvent::Data(s)) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(
            drained,
            vec!["line-0\n", "line-1\n", "line-2\n", "line-3\n"]
        );
        assert!(rx.try_recv().is_err());

        // Next send emits drop summary notice and the new line cleanly
        assert!(send_rx_data_nonblocking(
            &tx,
            "recovered\n".to_string(),
            &mut dropped
        ));
        assert_eq!(dropped, 0);
        assert!(matches!(
            rx.try_recv(),
            Ok(SerialRxEvent::Data(ref msg)) if msg.contains("Dropped 6 RX line(s)")
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(SerialRxEvent::Data(ref msg)) if msg == "recovered\n"
        ));
    }
}
