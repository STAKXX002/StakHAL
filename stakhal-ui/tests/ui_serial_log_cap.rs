mod common;

use gtk4::prelude::*;
use stakhal_ui::{append_serial_text, append_serial_text_with_cap, MAX_SERIAL_LOG_LINES};

#[test]
fn test_serial_log_buffer_never_exceeds_line_cap() {
    if common::require_display("test_serial_log_buffer_never_exceeds_line_cap").is_none() {
        return;
    }

    let scrolled = gtk4::ScrolledWindow::new();
    let view = gtk4::TextView::new();
    scrolled.set_child(Some(&view));

    // 1. Small explicit cap verifies continuous invariant + trimming from top
    let small_cap = 6;
    for i in 0..25 {
        append_serial_text_with_cap(&view, &scrolled, &format!("line-{i}\n"), small_cap);
        assert!(
            view.buffer().line_count() <= small_cap,
            "buffer line_count {} exceeded small cap {} after line {i}",
            view.buffer().line_count(),
            small_cap
        );
    }

    let buf = view.buffer();
    let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
    assert!(
        !text.contains("line-0\n"),
        "oldest top line should have been trimmed"
    );
    assert!(
        text.contains("line-24\n"),
        "newest bottom line must be retained"
    );

    // 2. Default production cap (MAX_SERIAL_LOG_LINES) never exceeded
    buf.set_text("");
    let bulk: String = (0..(MAX_SERIAL_LOG_LINES + 200))
        .map(|i| format!("entry-{i}\n"))
        .collect();
    append_serial_text(&view, &scrolled, &bulk);
    assert!(
        buf.line_count() <= MAX_SERIAL_LOG_LINES,
        "buffer line_count {} exceeded MAX_SERIAL_LOG_LINES {}",
        buf.line_count(),
        MAX_SERIAL_LOG_LINES
    );

    let full_text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
    assert!(!full_text.contains("entry-0\n"));
    let last_line = format!("entry-{}\n", MAX_SERIAL_LOG_LINES + 199);
    assert!(full_text.contains(&last_line));
}
