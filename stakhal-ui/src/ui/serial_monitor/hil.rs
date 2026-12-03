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
    pub btn_copy_report: gtk4::Button,
    pub progress_bar: gtk4::ProgressBar,
    pub lbl_metrics: gtk4::Label,
    pub lbl_result_banner: gtk4::Label,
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

pub fn build_hil_panel() -> HilWidgets {
    let container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .width_request(390)
        .vexpand(true)
        .margin_end(16)
        .margin_bottom(12)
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
        .label("[ ENDURANCE SOAK TEST ]")
        .halign(gtk4::Align::Start)
        .css_classes(vec!["caption".to_string(), "data-mono".to_string()])
        .build();

    let lbl_header_summary = gtk4::Label::builder()
        .label("0 step(s) configured")
        .hexpand(true)
        .halign(gtk4::Align::End)
        .css_classes(vec![
            "caption".to_string(),
            "dim-label".to_string(),
            "data-mono".to_string(),
        ])
        .build();

    let header_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_start(10)
        .margin_end(10)
        .margin_top(10)
        .build();
    header_bar.append(&lbl_sidebar_title);
    header_bar.append(&lbl_header_summary);

    // Step Builder (3 compact rows so nothing clips in a 390px sidebar)
    let entry_cmd = gtk4::Entry::builder()
        .placeholder_text("Command (e.g. GO, CAL)")
        .hexpand(true)
        .width_chars(10)
        .css_classes(vec!["data-mono".to_string()])
        .build();

    let combo_gate = gtk4::DropDown::from_strings(&["State", "Match", "Delay"]);
    combo_gate.set_cursor_from_name(Some("pointer"));
    combo_gate.set_css_classes(&["stakhal-btn"]);
    combo_gate.set_tooltip_text(Some("Feedback condition required before advancing step"));

    let entry_target = gtk4::Entry::builder()
        .placeholder_text("Expected state (e.g. RUN)")
        .hexpand(true)
        .width_chars(14)
        .css_classes(vec!["data-mono".to_string()])
        .build();

    let step_row_cmd = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    step_row_cmd.append(&caption_label("CMD:"));
    step_row_cmd.append(&entry_cmd);
    step_row_cmd.append(&caption_label("GATE:"));
    step_row_cmd.append(&combo_gate);

    let step_row_target = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    step_row_target.append(&caption_label("WAIT:"));
    step_row_target.append(&entry_target);

    let spin_dwell_ms = gtk4::SpinButton::with_range(0.0, 60_000.0, 25.0);
    spin_dwell_ms.set_value(50.0);
    spin_dwell_ms.set_width_chars(6);
    spin_dwell_ms.set_tooltip_text(Some("Dwell time (ms) after match, or fixed delay duration"));

    let spin_timeout_ms = gtk4::SpinButton::with_range(50.0, 120_000.0, 100.0);
    spin_timeout_ms.set_value(3000.0);
    spin_timeout_ms.set_width_chars(6);
    spin_timeout_ms.set_tooltip_text(Some("Maximum wait timeout (ms) before faulting"));

    let btn_add_step = gtk4::Button::builder()
        .label("+ Add Step")
        .css_classes(vec!["stakhal-btn".to_string()])
        .tooltip_text("Append command step to endurance test sequence")
        .build();
    btn_add_step.set_cursor_from_name(Some("pointer"));

    let step_row_bottom = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    step_row_bottom.append(&caption_label("DWELL:"));
    step_row_bottom.append(&spin_dwell_ms);
    step_row_bottom.append(&caption_label("TIMEOUT:"));
    step_row_bottom.append(&spin_timeout_ms);
    let step_spacer = gtk4::Box::builder().hexpand(true).build();
    step_row_bottom.append(&step_spacer);
    step_row_bottom.append(&btn_add_step);

    // Step sequence list
    let list_steps = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(vec!["card".to_string()])
        .build();
    let list_scrolled = gtk4::ScrolledWindow::builder()
        .min_content_height(110)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .child(&list_steps)
        .build();

    // Config Block (2 compact rows)
    let spin_iterations = gtk4::SpinButton::with_range(1.0, 100_000.0, 10.0);
    spin_iterations.set_value(100.0);
    spin_iterations.set_width_chars(6);

    let entry_estop_cmd = gtk4::Entry::builder()
        .text("STOP")
        .width_chars(8)
        .hexpand(true)
        .css_classes(vec!["data-mono".to_string()])
        .tooltip_text("Emergency stop command transmitted immediately if any fault occurs")
        .build();

    let defaults = HilConfig::default();
    let entry_fault_patterns = gtk4::Entry::builder()
        .text(defaults.fault_patterns.join(","))
        .hexpand(true)
        .width_chars(16)
        .css_classes(vec!["data-mono".to_string()])
        .tooltip_text("Comma-separated case-insensitive fault keywords on RX lines")
        .build();

    let chk_stop_on_boot = gtk4::CheckButton::builder()
        .label("Reset Guard")
        .active(true)
        .tooltip_text("Fault immediately if firmware boot banner appears mid-test")
        .build();

    let config_row_top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    config_row_top.append(&caption_label("ITERS:"));
    config_row_top.append(&spin_iterations);
    config_row_top.append(&caption_label("E-STOP:"));
    config_row_top.append(&entry_estop_cmd);
    config_row_top.append(&chk_stop_on_boot);

    let config_row_bottom = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    config_row_bottom.append(&caption_label("FAULT RX:"));
    config_row_bottom.append(&entry_fault_patterns);

    // Controls + Progress Block
    let btn_run = gtk4::Button::builder()
        .label("Run")
        .hexpand(true)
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

    let btn_copy_report = gtk4::Button::builder()
        .label("Report")
        .css_classes(vec!["stakhal-btn".to_string(), "flat".to_string()])
        .tooltip_text("Copy HIL test timing & fault summary report to clipboard")
        .build();
    btn_copy_report.set_cursor_from_name(Some("pointer"));

    let progress_bar = gtk4::ProgressBar::builder()
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let lbl_metrics = gtk4::Label::builder()
        .label("Iter 0/100 · Steps 0 · 0.0 s")
        .halign(gtk4::Align::Start)
        .wrap(true)
        .css_classes(vec!["caption".to_string(), "data-mono".to_string()])
        .build();

    let controls_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    controls_row.append(&btn_run);
    controls_row.append(&btn_pause);
    controls_row.append(&btn_stop);
    controls_row.append(&btn_copy_report);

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

    let inner_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .vexpand(true)
        .margin_start(10)
        .margin_end(10)
        .margin_bottom(10)
        .build();
    inner_box.append(&step_row_cmd);
    inner_box.append(&step_row_target);
    inner_box.append(&step_row_bottom);
    inner_box.append(&list_scrolled);
    inner_box.append(&config_row_top);
    inner_box.append(&config_row_bottom);
    inner_box.append(&controls_row);
    inner_box.append(&progress_bar);
    inner_box.append(&lbl_metrics);
    inner_box.append(&lbl_result_banner);

    container.append(&header_bar);
    container.append(&inner_box);

    let revealer = gtk4::Revealer::builder()
        .reveal_child(false)
        .visible(false)
        .transition_type(gtk4::RevealerTransitionType::None)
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
        btn_copy_report,
        progress_bar,
        lbl_metrics,
        lbl_result_banner,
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
            .label("No sequence steps defined yet. Enter a command and click '+ Add Step'.")
            .margin_top(10)
            .margin_bottom(10)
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
    widgets.hil.btn_toggle.connect_toggled(move |btn| {
        let active = btn.is_active();
        revealer.set_visible(active);
        revealer.set_reveal_child(active);
        if active {
            btn.add_css_class("suggested-action");
        } else {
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
        let now = std::time::Instant::now();
        let actions = st_stop
            .borrow()
            .serial
            .borrow_mut()
            .hil_runner
            .stop(now, true);
        execute_hil_actions(actions, &st_stop, &wg_stop);
        rebuild_hil_steps_list(&st_stop, &wg_stop);
        refresh_hil_ui(&st_stop, &wg_stop);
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
