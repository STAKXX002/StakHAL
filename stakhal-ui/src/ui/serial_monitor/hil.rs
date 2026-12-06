use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;

use crate::state::{AppState, AppWidgets};
use crate::toolchain::hil_runner::{HilConfig, HilStatus, HilStep, StepGate};
use crate::ui::setup_serial::{ensure_hil_tick_pump, execute_hil_actions};
use crate::{update_build_status, StatusKind};

/// UI widget handles for the collapsible HIL Endurance Soak Test panel inside Serial Monitor.
#[derive(Clone)]
pub struct HilWidgets {
    pub container: gtk4::Box,
    pub btn_toggle: gtk4::ToggleButton,
    pub revealer: gtk4::Revealer,
    pub lbl_status: gtk4::Label,
    pub lbl_header_summary: gtk4::Label,
    pub entry_cmd: gtk4::Entry,
    pub combo_gate: gtk4::DropDown,
    pub entry_target: gtk4::Entry,
    pub spin_dwell_ms: gtk4::SpinButton,
    pub spin_timeout_ms: gtk4::SpinButton,
    pub btn_add_step: gtk4::Button,
    pub list_steps: gtk4::ListBox,
    pub spin_iterations: gtk4::SpinButton,
    pub entry_estop_cmd: gtk4::Entry,
    pub entry_fault_patterns: gtk4::Entry,
    pub chk_stop_on_boot: gtk4::CheckButton,
    pub btn_run: gtk4::Button,
    pub btn_pause: gtk4::Button,
    pub btn_stop: gtk4::Button,
    pub btn_big_estop: gtk4::Button,
    pub btn_copy_report: gtk4::Button,
    pub controls_row: gtk4::Box,
    pub footer_row: gtk4::Box,
    pub progress_bar: gtk4::ProgressBar,
    pub lbl_metrics: gtk4::Label,
    pub lbl_result_banner: gtk4::Label,
    pub lbl_big_estop_sub: gtk4::Label,
}

impl Default for HilWidgets {
    fn default() -> Self {
        build_hil_panel()
    }
}

fn caption_label(text: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(text)
        .css_classes(vec![
            "caption".to_string(),
            "dim-label".to_string(),
            "data-mono".to_string(),
        ])
        .valign(gtk4::Align::Center)
        .build()
}

static HIL_ESTOP_CSS_ONCE: std::sync::Once = std::sync::Once::new();

fn ensure_hil_estop_css() {
    if let Some(display) = gtk4::gdk::Display::default() {
        HIL_ESTOP_CSS_ONCE.call_once(|| {
            let provider = gtk4::CssProvider::new();
            crate::ui::load_css(
                &provider,
                "button.hil-big-estop { \
                   background-color: rgba(229, 72, 77, 0.24); \
                   border: 2px solid #E5484D; \
                   border-radius: 0px; \
                   color: #FFFFFF; \
                   text-shadow: 0 1px 6px rgba(0, 0, 0, 0.90); \
                   transition: background-color 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0); \
                 } \
                 button.hil-big-estop:hover { \
                   background-color: rgba(229, 72, 77, 0.40); \
                   border-color: #FF6B6E; \
                 } \
                 button.hil-big-estop:active { \
                   background-color: rgba(229, 72, 77, 0.62); \
                 } \
                 button.hil-big-estop label.estop-headline { \
                   font-size: 24px; \
                   font-weight: 700; \
                   letter-spacing: 2px; \
                 }",
            );
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        });
    }
}

pub fn build_hil_panel() -> HilWidgets {
    ensure_hil_estop_css();

    let container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(0)
        .width_request(500)
        .hexpand(false)
        .vexpand(true)
        .build();

    let hil_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .vexpand(true)
        .css_classes(vec!["card".to_string()])
        .build();

    let btn_toggle = gtk4::ToggleButton::builder()
        .label("Endurance")
        .active(false)
        .css_classes(vec!["stakhal-btn".to_string(), "caption".to_string()])
        .tooltip_text("Show/hide hardware-in-the-loop endurance soak test panel")
        .build();
    btn_toggle.set_cursor_from_name(Some("pointer"));

    let lbl_status = gtk4::Label::builder()
        .label("IDLE")
        .valign(gtk4::Align::Center)
        .css_classes(vec![
            "card".to_string(),
            "caption".to_string(),
            "data-mono".to_string(),
            "status-idle".to_string(),
        ])
        .build();

    let lbl_sidebar_title = gtk4::Label::builder()
        .label("ENDURANCE SOAK TEST")
        .halign(gtk4::Align::Start)
        .css_classes(vec!["caption".to_string(), "data-mono".to_string()])
        .build();

    let lbl_header_summary = gtk4::Label::builder()
        .label("0 step(s)")
        .hexpand(true)
        .halign(gtk4::Align::End)
        .css_classes(vec![
            "caption".to_string(),
            "dim-label".to_string(),
            "data-mono".to_string(),
        ])
        .build();

    let btn_copy_report = gtk4::Button::builder()
        .label("Report")
        .css_classes(vec!["stakhal-btn".to_string(), "caption".to_string()])
        .tooltip_text("Copy HIL test timing & fault summary report to clipboard")
        .build();
    btn_copy_report.set_cursor_from_name(Some("pointer"));

    let header_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_start(12)
        .margin_end(12)
        .margin_top(10)
        .build();
    header_bar.append(&lbl_sidebar_title);
    header_bar.append(&lbl_header_summary);
    header_bar.append(&btn_copy_report);

    let grid_caption = |text: &str| {
        gtk4::Label::builder()
            .label(text)
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Center)
            .width_chars(8)
            .xalign(0.0)
            .css_classes(vec![
                "caption".to_string(),
                "dim-label".to_string(),
                "data-mono".to_string(),
            ])
            .build()
    };

    // Section 1: Aligned Step Builder Grid
    let entry_cmd = gtk4::Entry::builder()
        .placeholder_text("GO, CAL, RET...")
        .hexpand(true)
        .width_chars(10)
        .max_width_chars(24)
        .css_classes(vec!["data-mono".to_string()])
        .build();

    let combo_gate = gtk4::DropDown::from_strings(&["State", "Match", "Delay"]);
    combo_gate.set_cursor_from_name(Some("pointer"));
    combo_gate.set_css_classes(&["stakhal-btn"]);
    combo_gate.set_tooltip_text(Some("Feedback condition required before advancing step"));

    let entry_target = gtk4::Entry::builder()
        .placeholder_text("Expected state (e.g. RUN)")
        .hexpand(true)
        .width_chars(10)
        .max_width_chars(22)
        .css_classes(vec!["data-mono".to_string()])
        .build();

    let gate_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .hexpand(true)
        .build();
    gate_row.append(&combo_gate);
    gate_row.append(&entry_target);

    let spin_dwell_ms = gtk4::SpinButton::with_range(0.0, 60_000.0, 25.0);
    spin_dwell_ms.set_value(50.0);
    spin_dwell_ms.set_width_chars(5);
    spin_dwell_ms.set_hexpand(true);
    spin_dwell_ms.set_tooltip_text(Some("Dwell time (ms) after match, or fixed delay duration"));

    let spin_timeout_ms = gtk4::SpinButton::with_range(50.0, 120_000.0, 100.0);
    spin_timeout_ms.set_value(3000.0);
    spin_timeout_ms.set_width_chars(5);
    spin_timeout_ms.set_hexpand(true);
    spin_timeout_ms.set_tooltip_text(Some("Maximum wait timeout (ms) before faulting"));

    let timing_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .hexpand(true)
        .build();
    timing_row.append(&caption_label("Dwell"));
    timing_row.append(&spin_dwell_ms);
    timing_row.append(&caption_label("Max"));
    timing_row.append(&spin_timeout_ms);

    let btn_add_step = gtk4::Button::builder()
        .label("+ Add Step")
        .hexpand(true)
        .css_classes(vec!["stakhal-btn".to_string()])
        .tooltip_text("Append command step to endurance test sequence")
        .build();
    btn_add_step.set_cursor_from_name(Some("pointer"));

    let builder_grid = gtk4::Grid::builder()
        .row_spacing(8)
        .column_spacing(10)
        .build();
    builder_grid.attach(&grid_caption("COMMAND"), 0, 0, 1, 1);
    builder_grid.attach(&entry_cmd, 1, 0, 1, 1);
    builder_grid.attach(&grid_caption("GATE"), 0, 1, 1, 1);
    builder_grid.attach(&gate_row, 1, 1, 1, 1);
    builder_grid.attach(&grid_caption("WAIT MS"), 0, 2, 1, 1);
    builder_grid.attach(&timing_row, 1, 2, 1, 1);
    builder_grid.attach(&btn_add_step, 0, 3, 2, 1);

    // Section 2: Sequence List (fills middle cleanly with framed area)
    let list_steps = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(vec!["boxed-list".to_string()])
        .build();
    let list_scrolled = gtk4::ScrolledWindow::builder()
        .min_content_height(120)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .css_classes(vec!["card".to_string()])
        .child(&list_steps)
        .build();

    // Section 3: Safety & Iterations Grid
    let spin_iterations = gtk4::SpinButton::with_range(1.0, 100_000.0, 10.0);
    spin_iterations.set_value(100.0);
    spin_iterations.set_width_chars(5);
    spin_iterations.set_hexpand(true);

    let entry_estop_cmd = gtk4::Entry::builder()
        .text("STOP")
        .width_chars(6)
        .max_width_chars(12)
        .hexpand(true)
        .css_classes(vec!["data-mono".to_string()])
        .tooltip_text("Emergency stop command transmitted immediately if any fault occurs")
        .build();

    let iters_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .hexpand(true)
        .build();
    iters_row.append(&spin_iterations);
    iters_row.append(&caption_label("E-Stop"));
    iters_row.append(&entry_estop_cmd);

    let defaults = HilConfig::default();
    let entry_fault_patterns = gtk4::Entry::builder()
        .text(defaults.fault_patterns.join(","))
        .hexpand(true)
        .width_chars(12)
        .max_width_chars(24)
        .css_classes(vec!["data-mono".to_string()])
        .tooltip_text("Comma-separated case-insensitive fault keywords on RX lines")
        .build();

    let chk_stop_on_boot = gtk4::CheckButton::builder()
        .label("Halt on unexpected reset / boot banner")
        .active(true)
        .tooltip_text("Fault immediately if firmware boot banner appears mid-test")
        .build();

    let config_grid = gtk4::Grid::builder()
        .row_spacing(8)
        .column_spacing(10)
        .build();
    config_grid.attach(&grid_caption("ITERS"), 0, 0, 1, 1);
    config_grid.attach(&iters_row, 1, 0, 1, 1);
    config_grid.attach(&grid_caption("FAULT RX"), 0, 1, 1, 1);
    config_grid.attach(&entry_fault_patterns, 1, 1, 1, 1);
    config_grid.attach(&grid_caption("GUARD"), 0, 2, 1, 1);
    config_grid.attach(&chk_stop_on_boot, 1, 2, 1, 1);

    // Section 4: Equal-width Execution Controls + Telemetry
    let btn_run = gtk4::Button::builder()
        .label("Run")
        .css_classes(vec![
            "stakhal-btn".to_string(),
            "suggested-action".to_string(),
        ])
        .build();
    btn_run.set_cursor_from_name(Some("pointer"));

    let btn_pause = gtk4::Button::builder()
        .label("Pause")
        .sensitive(false)
        .css_classes(vec!["stakhal-btn".to_string()])
        .build();
    btn_pause.set_cursor_from_name(Some("pointer"));

    let btn_stop = gtk4::Button::builder()
        .label("E-Stop")
        .sensitive(false)
        .css_classes(vec![
            "stakhal-btn".to_string(),
            "destructive-action".to_string(),
        ])
        .tooltip_text("Halt test immediately and transmit emergency stop command")
        .build();
    btn_stop.set_cursor_from_name(Some("pointer"));

    let controls_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .homogeneous(true)
        .spacing(8)
        .build();
    controls_row.append(&btn_run);
    controls_row.append(&btn_pause);
    controls_row.append(&btn_stop);

    let progress_bar = gtk4::ProgressBar::builder()
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let lbl_metrics = gtk4::Label::builder()
        .label("Iter 0/100 · Step 0/0 · 0.0 s")
        .hexpand(true)
        .halign(gtk4::Align::Start)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(vec!["caption".to_string(), "data-mono".to_string()])
        .build();

    let lbl_result_banner = gtk4::Label::builder()
        .visible(false)
        .halign(gtk4::Align::Start)
        .wrap(true)
        .css_classes(vec![
            "card".to_string(),
            "caption".to_string(),
            "data-mono".to_string(),
        ])
        .build();

    let lbl_big_estop_title = gtk4::Label::builder()
        .label("EMERGENCY STOP")
        .css_classes(vec!["estop-headline".to_string()])
        .build();
    let lbl_big_estop_sub = gtk4::Label::builder()
        .label("Click anywhere on Serial Monitor to halt test & send 'STOP'")
        .css_classes(vec!["caption".to_string(), "data-mono".to_string()])
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .build();
    let big_estop_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .build();
    big_estop_box.append(&lbl_big_estop_title);
    big_estop_box.append(&lbl_big_estop_sub);

    let btn_big_estop = gtk4::Button::builder()
        .visible(false)
        .hexpand(true)
        .vexpand(true)
        .child(&big_estop_box)
        .tooltip_text(
            "Click anywhere on the Serial Monitor to immediately halt the test and send E-Stop",
        )
        .css_classes(vec!["hil-big-estop".to_string()])
        .build();
    btn_big_estop.set_cursor_from_name(Some("pointer"));

    let inner_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .vexpand(true)
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(12)
        .build();
    inner_box.append(&builder_grid);
    inner_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    inner_box.append(&list_scrolled);
    inner_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    inner_box.append(&config_grid);
    inner_box.append(&progress_bar);
    inner_box.append(&lbl_result_banner);

    hil_card.append(&header_bar);
    hil_card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    hil_card.append(&inner_box);

    // Match Serial Monitor bottom rows: action row (same level as Send) + footer row (same level as QUICK)
    let action_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .margin_top(8)
        .build();
    controls_row.set_hexpand(true);
    action_row.append(&controls_row);

    let footer_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .build();
    lbl_metrics.set_valign(gtk4::Align::Center);
    footer_row.append(&lbl_metrics);

    container.append(&hil_card);
    container.append(&action_row);
    container.append(&footer_row);

    let transition_ms = crate::ui::tokens::motion::effective_duration_ms(
        crate::ui::tokens::motion::DURATION_MEDIUM_MS,
    ) as u32;
    let revealer = gtk4::Revealer::builder()
        .reveal_child(false)
        .visible(false)
        .transition_type(gtk4::RevealerTransitionType::SlideLeft)
        .transition_duration(transition_ms)
        .vexpand(true)
        .child(&container)
        .build();

    HilWidgets {
        container,
        btn_toggle,
        revealer,
        lbl_status,
        lbl_header_summary,
        entry_cmd,
        combo_gate,
        entry_target,
        spin_dwell_ms,
        spin_timeout_ms,
        btn_add_step,
        list_steps,
        spin_iterations,
        entry_estop_cmd,
        entry_fault_patterns,
        chk_stop_on_boot,
        btn_run,
        btn_pause,
        btn_stop,
        btn_big_estop,
        btn_copy_report,
        controls_row: action_row,
        footer_row,
        progress_bar,
        lbl_metrics,
        lbl_result_banner,
        lbl_big_estop_sub,
    }
}

/// Synchronizes all HIL widgets with the current [`crate::toolchain::hil_runner::HilRunner`] state.
pub fn refresh_hil_ui(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let hil = &widgets.hil;
    let now = std::time::Instant::now();

    let (snap, draft_count, avg_summary) = {
        let st = state.borrow();
        let ser = st.serial.borrow();
        let snap = ser.hil_runner.snapshot(now);
        let avg_parts: Vec<String> = snap
            .step_stats
            .iter()
            .enumerate()
            .filter(|(_, s)| s.completed_count > 0)
            .map(|(i, s)| format!("S{}:{:.0}ms", i + 1, s.avg_ms()))
            .collect();
        (snap, ser.hil_draft_steps.len(), avg_parts.join(" "))
    };

    let status_kind = match snap.status {
        HilStatus::Idle => StatusKind::Idle,
        HilStatus::Running => StatusKind::Active,
        HilStatus::Paused => StatusKind::Idle,
        HilStatus::Completed => StatusKind::Ready,
        HilStatus::Faulted => StatusKind::Error,
        HilStatus::Stopped => StatusKind::Idle,
    };
    update_build_status(&hil.lbl_status, snap.status.label(), status_kind);

    let elapsed_s = snap.elapsed_total_ms as f64 / 1000.0;
    let metrics_text = if avg_summary.is_empty() {
        format!(
            "Iter {}/{} · Step {}/{} · {:.1} s",
            snap.current_iteration,
            snap.total_iterations.max(1),
            snap.passed_steps,
            (snap.total_steps as u64) * (snap.total_iterations as u64),
            elapsed_s
        )
    } else {
        format!(
            "Iter {}/{} · {} · {:.1} s",
            snap.current_iteration,
            snap.total_iterations.max(1),
            avg_summary,
            elapsed_s
        )
    };
    hil.lbl_metrics.set_text(&metrics_text);

    let header_summary = match snap.status {
        HilStatus::Idle => format!("{} step(s) configured", draft_count),
        HilStatus::Running | HilStatus::Paused => format!(
            "Iter {}/{} · Step {}/{}",
            snap.current_iteration,
            snap.total_iterations,
            snap.current_step_index + 1,
            snap.total_steps
        ),
        HilStatus::Completed => format!(
            "PASSED {}/{} iterations ({:.1} s)",
            snap.passed_iterations, snap.total_iterations, elapsed_s
        ),
        HilStatus::Faulted | HilStatus::Stopped => metrics_text.clone(),
    };
    hil.lbl_header_summary.set_text(&header_summary);

    let total_expected_steps = (snap.total_steps as f64) * (snap.total_iterations.max(1) as f64);
    let fraction = if snap.status == HilStatus::Completed {
        1.0
    } else if total_expected_steps > 0.0 {
        (snap.passed_steps as f64 / total_expected_steps).clamp(0.0, 1.0)
    } else {
        0.0
    };
    hil.progress_bar.set_fraction(fraction);

    let is_running = snap.status == HilStatus::Running;
    let is_paused = snap.status == HilStatus::Paused;
    let is_active = snap.status.is_active();

    hil.btn_run.set_sensitive(!is_running);
    hil.btn_run
        .set_label(if is_paused { "Resume" } else { "Run" });
    hil.btn_pause.set_sensitive(is_running);
    hil.btn_stop.set_sensitive(is_active);
    hil.btn_big_estop.set_visible(is_active);
    if is_active {
        let stop_cmd = hil.entry_estop_cmd.text();
        let stop_label = if stop_cmd.trim().is_empty() {
            "halt"
        } else {
            stop_cmd.trim()
        };
        hil.lbl_big_estop_sub.set_text(&format!(
            "Click anywhere on Serial Monitor to halt & send '{}'  ·  Iter {}/{} Step {}/{}",
            stop_label,
            snap.current_iteration,
            snap.total_iterations,
            snap.current_step_index + 1,
            snap.total_steps
        ));
    }

    // Freeze sequence editor controls while a test is actively running or paused.
    hil.btn_add_step.set_sensitive(!is_active);
    hil.spin_iterations.set_sensitive(!is_active);
    hil.entry_estop_cmd.set_sensitive(!is_active);
    hil.entry_fault_patterns.set_sensitive(!is_active);
    hil.chk_stop_on_boot.set_sensitive(!is_active);

    hil.lbl_result_banner.remove_css_class("status-error");
    hil.lbl_result_banner.remove_css_class("status-ready");
    if let Some(reason) = snap.fault_reason {
        hil.lbl_result_banner
            .set_text(&format!("FAULT HALTED SYSTEM: {}", reason));
        hil.lbl_result_banner.add_css_class("status-error");
        hil.lbl_result_banner.set_visible(true);
    } else if snap.status == HilStatus::Completed {
        hil.lbl_result_banner.set_text(&format!(
            "PASS: Completed {}/{} iterations ({} steps) in {:.2} s",
            snap.passed_iterations, snap.total_iterations, snap.passed_steps, elapsed_s
        ));
        hil.lbl_result_banner.add_css_class("status-ready");
        hil.lbl_result_banner.set_visible(true);
    } else {
        hil.lbl_result_banner.set_visible(false);
    }
}

/// Rebuilds the visible step list rows from `SerialState::hil_draft_steps`.
pub fn rebuild_hil_steps_list(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let list = &widgets.hil.list_steps;
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }

    let (steps, is_active) = {
        let st = state.borrow();
        let ser = st.serial.borrow();
        (
            ser.hil_draft_steps.clone(),
            ser.hil_runner.status().is_active(),
        )
    };

    if steps.is_empty() {
        let empty = gtk4::Label::builder()
            .label("No steps configured yet.\nAdd commands above to build a cycle.")
            .justify(gtk4::Justification::Center)
            .vexpand(true)
            .valign(gtk4::Align::Center)
            .margin_top(16)
            .margin_bottom(16)
            .css_classes(vec!["caption".to_string(), "dim-label".to_string()])
            .build();
        list.append(&empty);
        return;
    }

    let len = steps.len();
    for (idx, step) in steps.iter().enumerate() {
        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .margin_start(8)
            .margin_end(8)
            .margin_top(4)
            .margin_bottom(4)
            .build();

        let timeout_part = match step.gate {
            StepGate::FixedDelayMs(_) => String::new(),
            _ => format!(" · timeout {}ms", step.timeout_ms),
        };
        let lbl = gtk4::Label::builder()
            .label(format!(
                "#{}  {}  ->  {}{}",
                idx + 1,
                step.command,
                step.gate.describe(),
                timeout_part
            ))
            .hexpand(true)
            .halign(gtk4::Align::Start)
            .css_classes(vec!["caption".to_string(), "data-mono".to_string()])
            .build();
        row.append(&lbl);

        let btn_up = gtk4::Button::builder()
            .icon_name("go-up-symbolic")
            .sensitive(!is_active && idx > 0)
            .css_classes(vec!["flat".to_string(), "caption".to_string()])
            .tooltip_text("Move step earlier")
            .build();
        let btn_down = gtk4::Button::builder()
            .icon_name("go-down-symbolic")
            .sensitive(!is_active && idx + 1 < len)
            .css_classes(vec!["flat".to_string(), "caption".to_string()])
            .tooltip_text("Move step later")
            .build();
        let btn_del = gtk4::Button::builder()
            .icon_name("user-trash-symbolic")
            .sensitive(!is_active)
            .css_classes(vec!["flat".to_string(), "caption".to_string()])
            .tooltip_text("Remove step")
            .build();

        let st_up = Rc::clone(state);
        let wg_up = Rc::clone(widgets);
        btn_up.connect_clicked(move |_| {
            {
                let st = st_up.borrow();
                let mut ser = st.serial.borrow_mut();
                if idx > 0 && idx < ser.hil_draft_steps.len() {
                    ser.hil_draft_steps.swap(idx, idx - 1);
                }
            }
            rebuild_hil_steps_list(&st_up, &wg_up);
            refresh_hil_ui(&st_up, &wg_up);
        });

        let st_down = Rc::clone(state);
        let wg_down = Rc::clone(widgets);
        btn_down.connect_clicked(move |_| {
            {
                let st = st_down.borrow();
                let mut ser = st.serial.borrow_mut();
                if idx + 1 < ser.hil_draft_steps.len() {
                    ser.hil_draft_steps.swap(idx, idx + 1);
                }
            }
            rebuild_hil_steps_list(&st_down, &wg_down);
            refresh_hil_ui(&st_down, &wg_down);
        });

        let st_del = Rc::clone(state);
        let wg_del = Rc::clone(widgets);
        btn_del.connect_clicked(move |_| {
            {
                let st = st_del.borrow();
                let mut ser = st.serial.borrow_mut();
                if idx < ser.hil_draft_steps.len() {
                    ser.hil_draft_steps.remove(idx);
                }
            }
            rebuild_hil_steps_list(&st_del, &wg_del);
            refresh_hil_ui(&st_del, &wg_del);
        });

        row.append(&btn_up);
        row.append(&btn_down);
        row.append(&btn_del);
        list.append(&row);
    }
}

fn read_draft_step_from_inputs(hil: &HilWidgets) -> Result<HilStep, String> {
    let command = hil.entry_cmd.text().trim().to_string();
    if command.is_empty() {
        return Err("Enter a UART command for the step".to_string());
    }

    let dwell_ms = hil.spin_dwell_ms.value().round().max(0.0) as u64;
    let timeout_ms = hil.spin_timeout_ms.value().round().max(50.0) as u64;
    let target = hil.entry_target.text().trim().to_string();

    let gate = match hil.combo_gate.selected() {
        0 => {
            if target.is_empty() {
                return Err("Enter an expected FSM state name".to_string());
            }
            StepGate::WaitForState {
                state: target,
                dwell_ms,
            }
        }
        1 => {
            if target.is_empty() {
                return Err("Enter an expected serial text pattern".to_string());
            }
            StepGate::WaitForMatch {
                pattern: target,
                dwell_ms,
            }
        }
        _ => StepGate::FixedDelayMs(dwell_ms),
    };

    Ok(HilStep::new(command, gate, timeout_ms))
}

fn build_config_from_widgets(state: &Rc<RefCell<AppState>>, hil: &HilWidgets) -> HilConfig {
    let steps = state.borrow().serial.borrow().hil_draft_steps.clone();
    let iterations = hil.spin_iterations.value().round().max(1.0) as u32;
    let emergency_stop_cmd = {
        let s = hil.entry_estop_cmd.text().trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let fault_patterns: Vec<String> = hil
        .entry_fault_patterns
        .text()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut cfg = HilConfig {
        iterations,
        steps,
        fault_patterns,
        stop_on_boot_banner: hil.chk_stop_on_boot.is_active(),
        emergency_stop_cmd,
        ..HilConfig::default()
    };

    // Preserve any FAULT/ERR states discovered in the loaded project state machines.
    if let Some(ref proj) = state.borrow().project.borrow().loaded_project {
        for sm in &proj.state_machines {
            for st_name in &sm.states {
                let upper = st_name.to_ascii_uppercase();
                if (upper.contains("FAULT") || upper.contains("ERR"))
                    && !cfg
                        .fault_states
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(st_name))
                {
                    cfg.fault_states.push(st_name.clone());
                }
            }
        }
    }

    cfg
}

/// Connects UI event handlers for the collapsible Endurance Soak Test panel.
pub fn setup_hil_handlers(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let revealer = widgets.hil.revealer.clone();
    revealer.connect_child_revealed_notify(|rev| {
        if !rev.reveals_child() && !rev.is_child_revealed() {
            rev.set_visible(false);
        }
    });
    widgets.hil.btn_toggle.connect_toggled(move |btn| {
        let active = btn.is_active();
        if active {
            revealer.set_visible(true);
            revealer.set_reveal_child(true);
            btn.add_css_class("suggested-action");
        } else {
            revealer.set_reveal_child(false);
            if !crate::ui::tokens::motion::is_animations_enabled()
                || revealer.transition_duration() == 0
            {
                revealer.set_visible(false);
            }
            btn.remove_css_class("suggested-action");
        }
    });

    // Gate mode switches placeholder & target entry sensitivity
    let entry_target = widgets.hil.entry_target.clone();
    let spin_timeout = widgets.hil.spin_timeout_ms.clone();
    widgets
        .hil
        .combo_gate
        .connect_selected_notify(move |cb| match cb.selected() {
            0 => {
                entry_target.set_sensitive(true);
                entry_target.set_placeholder_text(Some("Expected state (e.g. RUN)"));
                spin_timeout.set_sensitive(true);
            }
            1 => {
                entry_target.set_sensitive(true);
                entry_target.set_placeholder_text(Some("Expected serial text (e.g. OK)"));
                spin_timeout.set_sensitive(true);
            }
            _ => {
                entry_target.set_sensitive(false);
                entry_target.set_placeholder_text(Some("Fixed wait (see Dwell ms)"));
                spin_timeout.set_sensitive(false);
            }
        });

    let st_add = Rc::clone(state);
    let wg_add = Rc::clone(widgets);
    widgets.hil.btn_add_step.connect_clicked(move |_| {
        match read_draft_step_from_inputs(&wg_add.hil) {
            Ok(step) => {
                st_add
                    .borrow()
                    .serial
                    .borrow_mut()
                    .hil_draft_steps
                    .push(step);
                wg_add.hil.entry_cmd.set_text("");
                wg_add.hil.entry_target.set_text("");
                rebuild_hil_steps_list(&st_add, &wg_add);
                refresh_hil_ui(&st_add, &wg_add);
            }
            Err(err) => {
                wg_add.toast_overlay.add_toast(adw::Toast::new(&err));
            }
        }
    });

    let st_run = Rc::clone(state);
    let wg_run = Rc::clone(widgets);
    widgets.hil.btn_run.connect_clicked(move |_| {
        let now = std::time::Instant::now();
        let (is_connected, current_status) = {
            let st = st_run.borrow();
            let ser = st.serial.borrow();
            (ser.is_serial_connected, ser.hil_runner.status())
        };

        if !is_connected {
            wg_run.toast_overlay.add_toast(adw::Toast::new(
                "Connect to a serial port before running HIL test",
            ));
            return;
        }

        if current_status == HilStatus::Paused {
            let actions = st_run.borrow().serial.borrow_mut().hil_runner.resume(now);
            execute_hil_actions(actions, &st_run, &wg_run);
            ensure_hil_tick_pump(&st_run, &wg_run);
            refresh_hil_ui(&st_run, &wg_run);
            return;
        }

        let cfg = build_config_from_widgets(&st_run, &wg_run.hil);
        let res = st_run
            .borrow()
            .serial
            .borrow_mut()
            .hil_runner
            .start(cfg, now);
        match res {
            Ok(actions) => {
                execute_hil_actions(actions, &st_run, &wg_run);
                ensure_hil_tick_pump(&st_run, &wg_run);
                rebuild_hil_steps_list(&st_run, &wg_run);
                refresh_hil_ui(&st_run, &wg_run);
            }
            Err(err) => {
                wg_run.toast_overlay.add_toast(adw::Toast::new(&err));
            }
        }
    });

    let st_pause = Rc::clone(state);
    let wg_pause = Rc::clone(widgets);
    widgets.hil.btn_pause.connect_clicked(move |_| {
        let now = std::time::Instant::now();
        let actions = st_pause.borrow().serial.borrow_mut().hil_runner.pause(now);
        execute_hil_actions(actions, &st_pause, &wg_pause);
        refresh_hil_ui(&st_pause, &wg_pause);
    });

    let st_stop = Rc::clone(state);
    let wg_stop = Rc::clone(widgets);
    widgets.hil.btn_stop.connect_clicked(move |_| {
        trigger_manual_estop(&st_stop, &wg_stop);
    });

    let st_big_stop = Rc::clone(state);
    let wg_big_stop = Rc::clone(widgets);
    widgets.hil.btn_big_estop.connect_clicked(move |_| {
        trigger_manual_estop(&st_big_stop, &wg_big_stop);
    });

    let st_copy = Rc::clone(state);
    let wg_copy = Rc::clone(widgets);
    widgets.hil.btn_copy_report.connect_clicked(move |btn| {
        let report = st_copy
            .borrow()
            .serial
            .borrow()
            .hil_runner
            .format_summary_report(std::time::Instant::now());
        btn.clipboard().set_text(&report);
        wg_copy
            .toast_overlay
            .add_toast(adw::Toast::new("HIL endurance report copied to clipboard"));
    });

    rebuild_hil_steps_list(state, widgets);
    refresh_hil_ui(state, widgets);
}

fn trigger_manual_estop(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let now = std::time::Instant::now();
    let actions = state
        .borrow()
        .serial
        .borrow_mut()
        .hil_runner
        .stop(now, true);
    execute_hil_actions(actions, state, widgets);
    rebuild_hil_steps_list(state, widgets);
    refresh_hil_ui(state, widgets);
}
