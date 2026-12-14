mod common;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use stakhal_ui::execute_build_pipeline;
use stakhal_ui::state::{AppState, AppWidgets};
use stakhal_ui::toolchain;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[test]
fn test_async_cmake_configure_stays_responsive_and_surfaces_error() {
    if common::require_display("test_async_cmake_configure_stays_responsive_and_surfaces_error")
        .is_none()
    {
        return;
    }
    let _ = adw::init();

    if !toolchain::runner::is_executable_on_path("cmake") {
        eprintln!(
            "skipping test_async_cmake_configure_stays_responsive_and_surfaces_error: cmake not on PATH"
        );
        return;
    }

    let temp_dir =
        std::env::temp_dir().join(format!("stakhal_test_ui_cmake_cfg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).unwrap();

    // Sleep briefly so the GTK/GLib main loop visibly ticks during background configure,
    // then fail with a recognizable CMake error.
    std::fs::write(
        temp_dir.join("CMakeLists.txt"),
        r#"cmake_minimum_required(VERSION 3.22)
project(BrokenCmakeTest C)
execute_process(COMMAND "${CMAKE_COMMAND}" -E sleep 0.25)
message(FATAL_ERROR "DELIBERATE_BROKEN_CMAKE_TEST")
"#,
    )
    .unwrap();

    let detected = toolchain::builder::detect_build_system(&temp_dir)
        .expect("broken CMakeLists project should still be detected as CMake");

    let state = Rc::new(RefCell::new(AppState::default()));
    {
        let st = state.borrow();
        st.project.borrow_mut().project_dir = Some(temp_dir.clone());
        let mut bt = st.build_trace.borrow_mut();
        bt.has_build_system = true;
        bt.detected_build_system = Some(detected);
    }

    let widgets = Rc::new(AppWidgets {
        window: adw::ApplicationWindow::builder().build(),
        stack: gtk4::Stack::new(),
        toast_overlay: adw::ToastOverlay::new(),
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
        combo_port: gtk4::DropDown::builder().build(),
        btn_refresh_ports: gtk4::Button::new(),
        combo_baud: gtk4::DropDown::builder().build(),
        btn_connect_serial: gtk4::Button::new(),
        lbl_serial_status: gtk4::Label::new(None),
        lbl_serial_git_match: gtk4::Label::new(None),
        btn_clear_serial: gtk4::Button::new(),
        serial_log_view: gtk4::TextView::new(),
        serial_scrolled: gtk4::ScrolledWindow::new(),
        entry_command: gtk4::Entry::new(),
        btn_send_command: gtk4::Button::new(),
        box_quick_commands: gtk4::Box::new(gtk4::Orientation::Horizontal, 0),
        hil: Default::default(),
    });

    let start = Instant::now();
    execute_build_pipeline(false, &state, &widgets);
    let call_elapsed = start.elapsed();

    assert!(
        call_elapsed < Duration::from_millis(150),
        "execute_build_pipeline blocked the GTK main thread for {:?}",
        call_elapsed
    );
    assert!(
        state.borrow().build_trace.borrow().build_in_progress,
        "configure should still be running asynchronously"
    );
    assert_eq!(widgets.lbl_build_status.text(), "CONFIGURING...");

    // Count main-loop timer ticks while configure executes in background.
    let ticks_during_configure = Rc::new(Cell::new(0u32));
    let ticks_clone = Rc::clone(&ticks_during_configure);
    let state_tick = Rc::clone(&state);
    glib::timeout_add_local(Duration::from_millis(20), move || {
        if state_tick.borrow().build_trace.borrow().build_in_progress {
            ticks_clone.set(ticks_clone.get() + 1);
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    while state.borrow().build_trace.borrow().build_in_progress && Instant::now() < deadline {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
    while glib::MainContext::default().iteration(false) {}

    assert!(
        !state.borrow().build_trace.borrow().build_in_progress,
        "configure failed to finish within 10s"
    );
    assert!(
        ticks_during_configure.get() >= 3,
        "expected GLib main loop ticks during configure (>= 3), got {}",
        ticks_during_configure.get()
    );
    assert_eq!(widgets.lbl_build_status.text(), "CONFIGURE FAILED");
    assert!(widgets.btn_build.is_sensitive());
    assert!(widgets.btn_build_flash.is_sensitive());

    let buf = widgets.build_log_view.buffer();
    let log_text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
    assert!(
        log_text.contains("DELIBERATE_BROKEN_CMAKE_TEST"),
        "CMake error message missing from build log: {log_text}"
    );
    assert!(
        log_text.contains("[CONFIGURE FAILED]"),
        "Expected [CONFIGURE FAILED] in build log: {log_text}"
    );
    assert!(
        !log_text.contains("[BUILD]"),
        "Build step must be blocked after configure failure: {log_text}"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}
