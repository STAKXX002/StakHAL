mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::channel;

use gtk4::gdk;
use gtk4::prelude::*;
use libadwaita as adw;

use stakhal_ui::state::{AppState, AppWidgets};
use stakhal_ui::toolchain::hil_runner::{HilEvent, HilStatus};
use stakhal_ui::toolchain::serial::{ActiveSerialSession, SerialTxCommand};
use stakhal_ui::ui::serial_monitor::{
    build_serial_monitor_panel, setup_hil_handlers, SerialMonitorWidgets,
};
use stakhal_ui::ui::setup_serial::feed_hil_event;

fn assert_sent_cmd(rx: &std::sync::mpsc::Receiver<SerialTxCommand>, expected: &str) {
    match rx.try_recv().unwrap() {
        SerialTxCommand::Send(actual) => assert_eq!(actual, expected),
        SerialTxCommand::Disconnect => panic!("Expected Send({:?}), got Disconnect", expected),
    }
}

fn make_test_app_and_state() -> (Rc<RefCell<AppState>>, Rc<AppWidgets>) {
    let state = Rc::new(RefCell::new(AppState::default()));
    let window = adw::ApplicationWindow::builder().build();
    let stack = gtk4::Stack::new();
    let toast_overlay = adw::ToastOverlay::new();

    let SerialMonitorWidgets {
        serial_panel_box: _,
        btn_serial_back: _,
        combo_port,
        btn_refresh_ports,
        combo_baud,
        btn_connect: btn_connect_serial,
        lbl_serial_status,
        lbl_serial_git_match,
        btn_clear_log: btn_clear_serial,
        serial_log_view,
        serial_scrolled,
        entry_command,
        btn_send: btn_send_command,
        box_quick_commands,
        hil,
    } = build_serial_monitor_panel();

    let widgets = Rc::new(AppWidgets {
        window,
        stack,
        toast_overlay,
        lbl_discovered_dir: gtk4::Label::new(None),
        lbl_ioc_path: gtk4::Label::new(None),
        lbl_main_c_path: gtk4::Label::new(None),
        btn_load: gtk4::Button::new(),
        btn_build: gtk4::Button::new(),
        btn_build_flash: gtk4::Button::new(),
        btn_enable_traceability: gtk4::Button::new(),
        btn_call_graph: gtk4::Button::new(),
        btn_nucleo_pinout: gtk4::Button::new(),
        lbl_project_name: gtk4::Label::new(None),
        lbl_mcu_family: gtk4::Label::new(None),
        lbl_mcu_name: gtk4::Label::new(None),
        lbl_adapter_badge: gtk4::Label::new(None),
        lbl_build_traceability: gtk4::Label::new(None),
        area_traceability_verify: gtk4::DrawingArea::new(),
        git_widgets: Default::default(),
        lbl_periph_header: gtk4::Label::new(None),
        lbl_region_header: gtk4::Label::new(None),
        list_peripherals: gtk4::ListBox::new(),
        list_user_regions: gtk4::ListBox::new(),
        build_log_view: gtk4::TextView::new(),
        lbl_build_status: gtk4::Label::new(None),
        area_flash_verify: gtk4::DrawingArea::new(),
        btn_clear_log: gtk4::Button::new(),
        diagram_drawing_area: gtk4::DrawingArea::new(),
        btn_fit_to_view: gtk4::Button::new(),
        diagram_scrolled: gtk4::ScrolledWindow::new(),
        combo_state_machine: gtk4::DropDown::builder().build(),
        lbl_selected_info: gtk4::Label::new(None),
        pinout_drawing_area: gtk4::DrawingArea::new(),
        _pinout_scrolled: gtk4::ScrolledWindow::new(),
        combo_pinout_module: gtk4::DropDown::builder().build(),
        btn_serial_monitor: gtk4::Button::new(),
        combo_port,
        btn_refresh_ports,
        combo_baud,
        btn_connect_serial,
        lbl_serial_status,
        lbl_serial_git_match,
        btn_clear_serial,
        serial_log_view,
        serial_scrolled,
        entry_command,
        btn_send_command,
        box_quick_commands,
        hil,
    });

    (state, widgets)
}

#[test]
fn test_hil_panel_step_builder_and_fault_abort_flow() {
    if common::require_display("test_hil_panel_step_builder_and_fault_abort_flow").is_none() {
        return;
    }
    let _ = adw::init();

    let (state, widgets) = make_test_app_and_state();
    setup_hil_handlers(&state, &widgets);

    // 1. Toggle button reveals the Endurance right-side drawer without reserving space when closed.
    assert!(!widgets.hil.revealer.is_visible());
    assert!(!widgets.hil.revealer.reveals_child());
    widgets.hil.btn_toggle.set_active(true);
    assert!(widgets.hil.revealer.is_visible());
    assert!(widgets.hil.revealer.reveals_child());
    assert_eq!(widgets.hil.lbl_status.text(), "IDLE");

    // 2. Add two steps through UI controls: CAL -> State 'CAL', GO -> Match 'OK'.
    widgets.hil.entry_cmd.set_text("CAL");
    widgets.hil.combo_gate.set_selected(0);
    widgets.hil.entry_target.set_text("CAL");
    widgets.hil.spin_dwell_ms.set_value(0.0);
    widgets.hil.spin_timeout_ms.set_value(2000.0);
    widgets.hil.btn_add_step.emit_clicked();

    widgets.hil.entry_cmd.set_text("GO");
    widgets.hil.combo_gate.set_selected(1);
    widgets.hil.entry_target.set_text("OK");
    widgets.hil.spin_dwell_ms.set_value(25.0);
    widgets.hil.btn_add_step.emit_clicked();

    assert_eq!(state.borrow().serial.borrow().hil_draft_steps.len(), 2);
    assert_eq!(
        widgets.hil.lbl_header_summary.text(),
        "2 step(s) configured"
    );

    // 3. Attach a mock serial session and launch 5 iterations via UI Run button.
    let (tx_cmd, rx_cmd) = channel::<SerialTxCommand>();
    {
        let st = state.borrow();
        let mut ser = st.serial.borrow_mut();
        ser.is_serial_connected = true;
        ser.serial_session = Some(ActiveSerialSession {
            port_name: "/dev/ttyMOCK0".to_string(),
            baud_rate: 115200,
            tx_cmd,
        });
    }
    widgets.hil.spin_iterations.set_value(5.0);
    widgets.hil.btn_run.emit_clicked();

    assert_eq!(
        state.borrow().serial.borrow().hil_runner.status(),
        HilStatus::Running
    );
    assert_eq!(widgets.hil.lbl_status.text(), "RUNNING");
    assert!(widgets.hil.btn_big_estop.is_visible());
    assert_sent_cmd(&rx_cmd, "CAL\r\n");

    // 4. Advance step 0 via MatchedState("CAL") -> dispatches "GO\r\n".
    feed_hil_event(HilEvent::MatchedState("CAL".to_string()), &state, &widgets);
    assert_sent_cmd(&rx_cmd, "GO\r\n");

    // 5. Inject a hardware fault line -> immediate Faulted status + STOP transmitted!
    feed_hil_event(
        HilEvent::RxLine("ERR: OVERCURRENT DETECTED".to_string()),
        &state,
        &widgets,
    );
    assert_eq!(
        state.borrow().serial.borrow().hil_runner.status(),
        HilStatus::Faulted
    );
    assert_eq!(widgets.hil.lbl_status.text(), "FAULTED");
    assert!(widgets.hil.lbl_result_banner.is_visible());
    assert!(widgets
        .hil
        .lbl_result_banner
        .text()
        .contains("FAULT HALTED SYSTEM"));
    assert!(!widgets.hil.btn_big_estop.is_visible());
    assert_sent_cmd(&rx_cmd, "STOP\r\n");

    // 5b. Start another run and verify clicking the big Serial Monitor E-Stop overlay halts immediately.
    widgets.hil.btn_run.emit_clicked();
    assert_eq!(
        state.borrow().serial.borrow().hil_runner.status(),
        HilStatus::Running
    );
    assert!(widgets.hil.btn_big_estop.is_visible());
    assert_sent_cmd(&rx_cmd, "CAL\r\n");

    widgets.hil.btn_big_estop.emit_clicked();
    assert_eq!(
        state.borrow().serial.borrow().hil_runner.status(),
        HilStatus::Stopped
    );
    assert!(!widgets.hil.btn_big_estop.is_visible());
    assert_sent_cmd(&rx_cmd, "STOP\r\n");

    // 6. Verify window geometry: collapsed drawer reserves 0px, expanded shares row cleanly.
    let panel2 = build_serial_monitor_panel();
    let probe_win = adw::Window::builder()
        .default_width(1280)
        .default_height(720)
        .content(&panel2.serial_panel_box)
        .build();
    let rev2 = panel2.hil.revealer.clone();
    panel2.hil.btn_toggle.connect_toggled(move |btn| {
        let active = btn.is_active();
        rev2.set_visible(active);
        rev2.set_reveal_child(active);
    });
    probe_win.present();

    let ctx = gtk4::glib::MainContext::default();
    for _ in 0..6 {
        std::thread::sleep(std::time::Duration::from_millis(15));
        while ctx.iteration(false) {}
    }

    let collapsed_log_w = panel2.serial_scrolled.width();
    assert!(
        collapsed_log_w >= 1100,
        "Collapsed Serial Monitor log should span nearly full window width, got {}",
        collapsed_log_w
    );

    panel2.hil.btn_toggle.set_active(true);
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        while ctx.iteration(false) {}
    }

    let expanded_sidebar_w = panel2.hil.container.width();
    let expanded_log_w = panel2.serial_scrolled.width();
    assert!(
        (470..=550).contains(&expanded_sidebar_w),
        "Expanded Endurance sidebar width should match comfortable ~500px default (470..=550px), got {}",
        expanded_sidebar_w
    );
    assert!(
        expanded_log_w < collapsed_log_w - 300,
        "Expanded Serial Monitor log ({}) should share row with right sidebar ({})",
        expanded_log_w,
        collapsed_log_w
    );

    // Attach close notification handler (same as setup_hil_handlers) and verify smooth close.
    panel2.hil.revealer.connect_child_revealed_notify(|rev| {
        if !rev.reveals_child() && !rev.is_child_revealed() {
            rev.set_visible(false);
        }
    });
    panel2.hil.btn_toggle.set_active(false);
    for _ in 0..25 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        while ctx.iteration(false) {}
    }
    assert!(
        !panel2.hil.revealer.is_visible(),
        "Revealer should hide cleanly after SlideLeft close completes"
    );
    assert!(
        panel2.serial_scrolled.width() >= 1100,
        "Serial Monitor log should reclaim full width after closing sidebar, got {}",
        panel2.serial_scrolled.width()
    );
    probe_win.close();

    if let Ok(out_path) = std::env::var("STAKHAL_HIL_PREVIEW_OUT") {
        render_hil_running_preview(&out_path);
    }
}

fn render_hil_running_preview(out_path: &str) {
    let provider = gtk4::CssProvider::new();
    stakhal_ui::ui::load_css(
        &provider,
        &stakhal_ui::build_css(&stakhal_ui::ui::tokens::Palette::DEFAULT),
    );
    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);

    let (st_prev, wg_prev) = make_test_app_and_state();
    // Re-wrap with real serial_panel_box from build_serial_monitor_panel so full layout renders cleanly.
    let panel = build_serial_monitor_panel();
    let widgets_full = Rc::new(AppWidgets {
        window: wg_prev.window.clone(),
        stack: wg_prev.stack.clone(),
        toast_overlay: wg_prev.toast_overlay.clone(),
        lbl_discovered_dir: wg_prev.lbl_discovered_dir.clone(),
        lbl_ioc_path: wg_prev.lbl_ioc_path.clone(),
        lbl_main_c_path: wg_prev.lbl_main_c_path.clone(),
        btn_load: wg_prev.btn_load.clone(),
        btn_build: wg_prev.btn_build.clone(),
        btn_build_flash: wg_prev.btn_build_flash.clone(),
        btn_enable_traceability: wg_prev.btn_enable_traceability.clone(),
        btn_call_graph: wg_prev.btn_call_graph.clone(),
        btn_nucleo_pinout: wg_prev.btn_nucleo_pinout.clone(),
        lbl_project_name: wg_prev.lbl_project_name.clone(),
        lbl_mcu_family: wg_prev.lbl_mcu_family.clone(),
        lbl_mcu_name: wg_prev.lbl_mcu_name.clone(),
        lbl_adapter_badge: wg_prev.lbl_adapter_badge.clone(),
        lbl_build_traceability: wg_prev.lbl_build_traceability.clone(),
        area_traceability_verify: wg_prev.area_traceability_verify.clone(),
        git_widgets: wg_prev.git_widgets.clone(),
        lbl_periph_header: wg_prev.lbl_periph_header.clone(),
        lbl_region_header: wg_prev.lbl_region_header.clone(),
        list_peripherals: wg_prev.list_peripherals.clone(),
        list_user_regions: wg_prev.list_user_regions.clone(),
        build_log_view: wg_prev.build_log_view.clone(),
        lbl_build_status: wg_prev.lbl_build_status.clone(),
        area_flash_verify: wg_prev.area_flash_verify.clone(),
        btn_clear_log: wg_prev.btn_clear_log.clone(),
        diagram_drawing_area: wg_prev.diagram_drawing_area.clone(),
        btn_fit_to_view: wg_prev.btn_fit_to_view.clone(),
        diagram_scrolled: wg_prev.diagram_scrolled.clone(),
        combo_state_machine: wg_prev.combo_state_machine.clone(),
        lbl_selected_info: wg_prev.lbl_selected_info.clone(),
        pinout_drawing_area: wg_prev.pinout_drawing_area.clone(),
        _pinout_scrolled: wg_prev._pinout_scrolled.clone(),
        combo_pinout_module: wg_prev.combo_pinout_module.clone(),
        btn_serial_monitor: wg_prev.btn_serial_monitor.clone(),
        combo_port: panel.combo_port.clone(),
        btn_refresh_ports: panel.btn_refresh_ports.clone(),
        combo_baud: panel.combo_baud.clone(),
        btn_connect_serial: panel.btn_connect.clone(),
        lbl_serial_status: panel.lbl_serial_status.clone(),
        lbl_serial_git_match: panel.lbl_serial_git_match.clone(),
        btn_clear_serial: panel.btn_clear_log.clone(),
        serial_log_view: panel.serial_log_view.clone(),
        serial_scrolled: panel.serial_scrolled.clone(),
        entry_command: panel.entry_command.clone(),
        btn_send_command: panel.btn_send.clone(),
        box_quick_commands: panel.box_quick_commands.clone(),
        hil: panel.hil.clone(),
    });
    setup_hil_handlers(&st_prev, &widgets_full);

    // Populate connected serial bar, quick commands, and realistic serial log output
    widgets_full
        .combo_port
        .set_model(Some(&gtk4::StringList::new(&["/dev/ttyACM0"])));
    widgets_full.btn_connect_serial.set_label("Disconnect");
    widgets_full
        .btn_connect_serial
        .remove_css_class("suggested-action");
    widgets_full
        .btn_connect_serial
        .add_css_class("destructive-action");
    stakhal_ui::update_build_status(
        &widgets_full.lbl_serial_status,
        "CONNECTED",
        stakhal_ui::StatusKind::Ready,
    );
    let lbl_q = gtk4::Label::builder()
        .label("QUICK:")
        .css_classes(vec![
            "caption".to_string(),
            "dim-label".to_string(),
            "data-mono".to_string(),
        ])
        .build();
    widgets_full.box_quick_commands.append(&lbl_q);
    for cmd in ["CAL", "GO", "RET", "POS", "STOP"] {
        let b = gtk4::Button::builder()
            .label(cmd)
            .css_classes(vec![
                "stakhal-btn".to_string(),
                "flat".to_string(),
                "caption".to_string(),
            ])
            .build();
        widgets_full.box_quick_commands.append(&b);
    }

    widgets_full.serial_log_view.buffer().set_text(
        "[SERIAL] Connected to /dev/ttyACM0 at 115200 baud (8N1).\n\
         [HIL] Started endurance soak test: 25 iterations x 3 steps\n\
         [HIL I1:S1] > CAL\n\
         STATE -> CAL (zeroed OK)\n\
         [HIL I1:S2] > GO\n\
         STATE -> RUN\n\
         [HIL I1:S3] > RET\n\
         STATE -> IDLE\n\
         [HIL I2:S1] > CAL\n\
         STATE -> CAL (zeroed OK)\n\
         [HIL I2:S2] > GO\n\
         STATE -> RUN\n",
    );

    // Populate 3 sequence steps & start an active running test via mock TX
    let (tx_cmd, _rx_cmd) = channel::<SerialTxCommand>();
    {
        let st = st_prev.borrow();
        let mut ser = st.serial.borrow_mut();
        ser.is_serial_connected = true;
        ser.serial_session = Some(ActiveSerialSession {
            port_name: "/dev/ttyACM0".to_string(),
            baud_rate: 115200,
            tx_cmd,
        });
        ser.hil_draft_steps = vec![
            stakhal_ui::toolchain::hil_runner::HilStep::new(
                "CAL",
                stakhal_ui::toolchain::hil_runner::StepGate::WaitForState {
                    state: "CAL".to_string(),
                    dwell_ms: 0,
                },
                2000,
            ),
            stakhal_ui::toolchain::hil_runner::HilStep::new(
                "GO",
                stakhal_ui::toolchain::hil_runner::StepGate::WaitForState {
                    state: "RUN".to_string(),
                    dwell_ms: 50,
                },
                3000,
            ),
            stakhal_ui::toolchain::hil_runner::HilStep::new(
                "RET",
                stakhal_ui::toolchain::hil_runner::StepGate::FixedDelayMs(100),
                1000,
            ),
        ];
    }
    stakhal_ui::ui::serial_monitor::rebuild_hil_steps_list(&st_prev, &widgets_full);
    widgets_full.hil.spin_iterations.set_value(25.0);
    widgets_full.hil.btn_toggle.set_active(true);
    widgets_full.hil.btn_run.emit_clicked();

    // Advance several steps so progress bar + metrics show live active mid-run progress
    feed_hil_event(
        HilEvent::MatchedState("CAL".to_string()),
        &st_prev,
        &widgets_full,
    );
    feed_hil_event(
        HilEvent::MatchedState("RUN".to_string()),
        &st_prev,
        &widgets_full,
    );

    let win = adw::Window::builder()
        .title("StakHAL v0.5.1")
        .default_width(1280)
        .default_height(820)
        .content(&panel.serial_panel_box)
        .build();
    win.present();

    let ctx = gtk4::glib::MainContext::default();
    for _ in 0..25 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        while ctx.iteration(false) {}
    }

    let paintable = gtk4::WidgetPaintable::new(Some(&win));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, 1280.0, 820.0);
    if let Some(node) = snapshot.to_node() {
        let renderer = gtk4::gsk::CairoRenderer::new();
        if renderer.realize(None).is_ok() {
            let texture = renderer.render_texture(&node, None);
            texture.save_to_png(out_path).unwrap();
            renderer.unrealize();
        }
    }
    win.close();
}
