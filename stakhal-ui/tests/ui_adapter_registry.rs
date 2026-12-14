mod common;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use stakhal_ui::state::{AppState, AppWidgets};
use stakhal_ui::ui::main_panel::{build_main_panel, MainPanelWidgets};
use stakhal_ui::ui::serial_monitor::{build_serial_monitor_panel, SerialMonitorWidgets};
use stakhal_ui::ui::setup_build_flash::{execute_build_pipeline, run_probe_detection_and_flash};
use stakhal_ui::ui::setup_project::{do_load_project, try_discover_folder};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn build_test_widgets() -> Rc<AppWidgets> {
    let MainPanelWidgets {
        lbl_discovered_dir,
        lbl_ioc_path,
        lbl_main_c_path,
        btn_load,
        btn_build,
        btn_build_flash,
        btn_enable_traceability,
        btn_call_graph,
        btn_nucleo_pinout,
        lbl_project_name,
        lbl_mcu_family,
        lbl_mcu_name,
        lbl_adapter_badge,
        lbl_build_traceability,
        area_traceability_verify,
        git_widgets,
        lbl_periph_header,
        lbl_region_header,
        list_peripherals,
        list_user_regions,
        build_log_view,
        lbl_build_status,
        area_flash_verify,
        btn_clear_log,
        btn_serial_monitor,
        ..
    } = build_main_panel();

    let SerialMonitorWidgets {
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
        ..
    } = build_serial_monitor_panel();

    Rc::new(AppWidgets {
        window: adw::ApplicationWindow::builder().build(),
        stack: gtk4::Stack::new(),
        toast_overlay: adw::ToastOverlay::new(),
        lbl_discovered_dir,
        lbl_ioc_path,
        lbl_main_c_path,
        btn_load,
        btn_call_graph,
        btn_nucleo_pinout,
        lbl_project_name,
        lbl_mcu_family,
        lbl_mcu_name,
        lbl_adapter_badge,
        lbl_build_traceability,
        area_traceability_verify,
        git_widgets,
        lbl_periph_header,
        lbl_region_header,
        list_peripherals,
        list_user_regions,
        btn_build,
        btn_build_flash,
        btn_enable_traceability,
        build_log_view,
        lbl_build_status,
        area_flash_verify,
        btn_clear_log,
        diagram_drawing_area: gtk4::DrawingArea::new(),
        btn_fit_to_view: gtk4::Button::new(),
        diagram_scrolled: gtk4::ScrolledWindow::new(),
        combo_state_machine: gtk4::DropDown::builder().build(),
        lbl_selected_info: gtk4::Label::new(None),
        pinout_drawing_area: gtk4::DrawingArea::new(),
        _pinout_scrolled: gtk4::ScrolledWindow::new(),
        combo_pinout_module: gtk4::DropDown::builder().build(),
        btn_serial_monitor,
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
    })
}

fn read_text_view(tv: &gtk4::TextView) -> String {
    let buf = tv.buffer();
    buf.text(&buf.start_iter(), &buf.end_iter(), true)
        .to_string()
}

fn pump_until<F: Fn() -> bool>(cond: F, timeout: Duration) -> bool {
    let start = Instant::now();
    while !cond() && start.elapsed() < timeout {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
    while glib::MainContext::default().iteration(false) {}
    cond()
}

#[test]
fn test_ui_adapter_registry_load_and_headless_only_message() {
    if common::require_display("test_ui_adapter_registry_load_and_headless_only_message").is_none()
    {
        return;
    }
    let _ = adw::init();

    let state = Rc::new(RefCell::new(AppState::default()));
    let widgets = build_test_widgets();

    // 1. Fixture project loads through registry and displays adapter name + confidence
    let fixture_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stakhal-core/tests/fixtures/aa_ns_stm32");
    try_discover_folder(&fixture_dir, &state, &widgets);
    assert_eq!(
        state
            .borrow()
            .project
            .borrow()
            .selected_adapter_id
            .as_deref(),
        Some("stm32-cube")
    );
    let badge_text = widgets.lbl_adapter_badge.text().to_string();
    assert!(
        badge_text.contains("STM32CubeMX Firmware") && badge_text.contains("Certain"),
        "expected adapter name & confidence in badge, got: {badge_text}"
    );

    do_load_project(&state, &widgets);
    assert!(
        state.borrow().project.borrow().loaded_project.is_some(),
        "fixture project must load via registry"
    );

    // 2. Non-STM32 folder reports None matched cleanly without crashing
    let non_stm_dir =
        std::env::temp_dir().join(format!("stakhal_ui_no_adapter_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&non_stm_dir);
    std::fs::create_dir_all(&non_stm_dir).unwrap();
    std::fs::write(non_stm_dir.join("README.md"), "# Generic folder\n").unwrap();
    try_discover_folder(&non_stm_dir, &state, &widgets);
    assert!(widgets.lbl_adapter_badge.text().contains("None matched"));
    let _ = std::fs::remove_dir_all(&non_stm_dir);

    // 3. uart-bootloader manifest surfaces "requires the headless agent" in UI on Build & Flash
    let uart_dir =
        std::env::temp_dir().join(format!("stakhal_ui_uart_manifest_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&uart_dir);
    std::fs::create_dir_all(uart_dir.join("Core/Src")).unwrap();
    std::fs::create_dir_all(uart_dir.join("Core/Inc")).unwrap();
    std::fs::create_dir_all(uart_dir.join("build")).unwrap();
    std::fs::write(
        uart_dir.join("AA_STM.ioc"),
        "ProjectManager.ProjectName=UartDemo\nMcu.Family=STM32F4\nMcu.Name=STM32F446RETx\n",
    )
    .unwrap();
    std::fs::write(
        uart_dir.join("Core/Src/main.c"),
        "int main(void) {\n  while (1) {\n  }\n}\n",
    )
    .unwrap();
    std::fs::write(
        uart_dir.join("Makefile"),
        "TARGET = demo\nBUILD_DIR = build\nall:\n\t@echo ok\n",
    )
    .unwrap();
    std::fs::write(uart_dir.join("build/demo.bin"), b"FAKEBIN").unwrap();
    std::fs::write(
        uart_dir.join("stakhal.toml"),
        r#"
adapter = "stm32-cube"

[flash]
method = "uart-bootloader"

[serial]
port = "/dev/ttyAMA0"
baud = 115200

[gpio]
chip = "/dev/gpiochip0"
boot0 = 17
nrst = 27
"#,
    )
    .unwrap();

    try_discover_folder(&uart_dir, &state, &widgets);
    do_load_project(&state, &widgets);

    // Clear log and trigger direct flash probe stage as well as full Build & Flash pipeline
    widgets.build_log_view.buffer().set_text("");
    run_probe_detection_and_flash(
        uart_dir.join("build/demo.bin"),
        &state,
        &widgets,
        uart_dir.clone(),
    );
    assert_eq!(widgets.lbl_build_status.text(), "HEADLESS ONLY");
    let log_direct = read_text_view(&widgets.build_log_view);
    assert!(
        log_direct.contains("requires the headless agent"),
        "expected headless-only message in log, got:\n{log_direct}"
    );

    // Also test full Build & Flash path completes build and hits headless-only guard without invoking st-info
    widgets.build_log_view.buffer().set_text("");
    execute_build_pipeline(true, &state, &widgets);
    let reached_headless = pump_until(
        || widgets.lbl_build_status.text() == "HEADLESS ONLY",
        Duration::from_secs(5),
    );
    assert!(
        reached_headless,
        "Build & Flash on uart-bootloader must end with HEADLESS ONLY, status was: {}",
        widgets.lbl_build_status.text()
    );
    let log_pipeline = read_text_view(&widgets.build_log_view);
    assert!(
        log_pipeline.contains("requires the headless agent"),
        "expected headless-only message after build, got:\n{log_pipeline}"
    );

    let _ = std::fs::remove_dir_all(&uart_dir);
}
