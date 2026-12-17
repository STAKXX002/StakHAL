mod common;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use stakhal_ui::state::{AppState, AppWidgets};
use stakhal_ui::toolchain::git::{read_project_git_snapshot, spawn_git_task};
use stakhal_ui::ui::main_panel::{build_main_panel, populate_branch_dropdown, MainPanelWidgets};
use stakhal_ui::ui::serial_monitor::{build_serial_monitor_panel, SerialMonitorWidgets};
use stakhal_ui::ui::setup_build_flash::{execute_build_pipeline, update_traceability_ui};
use stakhal_ui::ui::setup_project::{do_load_project, try_discover_folder};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git should run");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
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

#[test]
fn test_git_branch_awareness_end_to_end_and_nonblocking() {
    if common::require_display("test_git_branch_awareness_end_to_end_and_nonblocking").is_none() {
        return;
    }
    let _ = adw::init();

    // 1. Verify spawn_git_task runs off the GTK main thread and delivers results asynchronously
    let done = Rc::new(Cell::new(false));
    let done_cb = Rc::clone(&done);
    let worker_tid = Rc::new(Cell::new(None));
    let worker_tid_cb = Rc::clone(&worker_tid);
    let main_tid = std::thread::current().id();

    spawn_git_task(
        move || std::thread::current().id(),
        move |tid| {
            worker_tid_cb.set(Some(tid));
            done_cb.set(true);
        },
    );
    assert!(
        pump_until(|| done.get(), Duration::from_secs(2)),
        "spawn_git_task callback must complete"
    );
    assert_ne!(
        worker_tid.get(),
        Some(main_tid),
        "git task must run on worker thread"
    );

    let temp_dir = std::env::temp_dir().join(format!("stakhal_e2e_git_ui_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(temp_dir.join("Core/Src")).unwrap();
    std::fs::create_dir_all(temp_dir.join("Core/Inc")).unwrap();

    run_git(&temp_dir, &["init", "-b", "main"]);
    run_git(&temp_dir, &["config", "user.name", "Test"]);
    run_git(&temp_dir, &["config", "user.email", "t@example.com"]);

    std::fs::write(
        temp_dir.join("AA_STM.ioc"),
        "ProjectManager.ProjectName=Demo\nMcu.Family=STM32F4\nMcu.Name=STM32F446RETx\n",
    )
    .unwrap();
    std::fs::write(
        temp_dir.join("Core/Src/main.c"),
        "int main(void) {\n  while (1) {\n  }\n}\n",
    )
    .unwrap();
    std::fs::write(
        temp_dir.join("Makefile"),
        "TARGET = demo\nall:\n\techo built\n",
    )
    .unwrap();
    run_git(&temp_dir, &["add", "."]);
    run_git(&temp_dir, &["commit", "-m", "main baseline"]);

    run_git(&temp_dir, &["checkout", "-b", "feat/serial-link"]);
    std::fs::write(
        temp_dir.join("Core/Src/main.c"),
        "int main(void) {\n  /* serial link */\n  while (1) {\n  }\n}\n",
    )
    .unwrap();
    run_git(&temp_dir, &["add", "."]);
    run_git(&temp_dir, &["commit", "-m", "serial link"]);
    run_git(&temp_dir, &["checkout", "main"]);

    let state = Rc::new(RefCell::new(AppState::default()));
    let widgets = build_test_widgets();

    try_discover_folder(&temp_dir, &state, &widgets);
    do_load_project(&state, &widgets);

    // Wait for async git context population after load
    let loaded_ok = pump_until(
        || state.borrow().project.borrow().loaded_git_context.is_some(),
        Duration::from_secs(3),
    );
    assert!(loaded_ok, "loaded_git_context must populate asynchronously");

    let snap = read_project_git_snapshot(&temp_dir);
    populate_branch_dropdown(&widgets.git_widgets, &snap.branches, snap.context.as_ref());
    assert!(widgets.git_widgets.lbl_git_badge.text().contains("main @"));
    assert!(!widgets.git_widgets.box_stale_banner.is_visible());

    // Simulate serial banner matching loaded main branch
    let main_hash = state
        .borrow()
        .project
        .borrow()
        .loaded_git_context
        .as_ref()
        .unwrap()
        .short_hash
        .clone();
    let parsed_match = stakhal_ui::toolchain::traceability::parse_extended_build_banner(&format!(
        "AA_BUILD: {main_hash}\r\n"
    ));
    {
        let st = state.borrow();
        let mut bt = st.build_trace.borrow_mut();
        bt.captured_build_hash = Some(main_hash.clone());
        bt.captured_build_banner = parsed_match;
    }
    update_traceability_ui(&state, &widgets);
    assert!(widgets
        .lbl_serial_git_match
        .text()
        .contains("Running firmware matches loaded branch"));

    // Switch branch on disk -> Build must detect stale state, show banner, and refuse silent build
    run_git(&temp_dir, &["checkout", "feat/serial-link"]);
    execute_build_pipeline(false, &state, &widgets);

    let halted_stale = pump_until(
        || widgets.lbl_build_status.text() == "STALE RELOAD",
        Duration::from_secs(3),
    );
    assert!(halted_stale, "build must halt on stale branch switch");
    assert!(widgets.git_widgets.box_stale_banner.is_visible());
    assert!(widgets
        .git_widgets
        .lbl_git_badge
        .text()
        .contains("feat/serial-link"));

    // Serial boot banner from old main hash now indicates mismatch
    update_traceability_ui(&state, &widgets);
    // Still compared against loaded_git (main) until reloaded, after reload it compares against feat/serial-link
    do_load_project(&state, &widgets);
    assert!(pump_until(
        || state
            .borrow()
            .project
            .borrow()
            .loaded_git_context
            .as_ref()
            .and_then(|c| c.branch.as_deref())
            == Some("feat/serial-link"),
        Duration::from_secs(3),
    ));
    update_traceability_ui(&state, &widgets);
    assert!(widgets
        .lbl_serial_git_match
        .text()
        .contains("Board is running a different build"));

    // Tag current feat/serial-link commit and verify release + git-describe banners match through BannerSpec
    run_git(&temp_dir, &["tag", "v0.7.0"]);
    let feat_hash = state
        .borrow()
        .project
        .borrow()
        .loaded_git_context
        .as_ref()
        .unwrap()
        .short_hash
        .clone();
    let spec = {
        let st = state.borrow();
        let proj = st.project.borrow();
        let adapter = proj
            .selected_adapter_id
            .as_deref()
            .and_then(|id| proj.adapter_registry.get(id));
        stakhal_ui::toolchain::traceability::resolve_active_banner_spec(
            adapter.as_deref(),
            proj.project_manifest.as_ref(),
        )
    };
    for banner_line in [
        "AA_BUILD: v0.7.0\r\n".to_string(),
        format!("AA_BUILD: v0.7.0-0-g{feat_hash}\r\n"),
    ] {
        let parsed = stakhal_ui::toolchain::traceability::parse_extended_build_banner_with_spec(
            &banner_line,
            Some(&spec),
        )
        .expect("banner parses through BannerSpec");
        {
            let st = state.borrow();
            let mut bt = st.build_trace.borrow_mut();
            bt.captured_build_hash = Some(parsed.hash_token.clone());
            bt.captured_build_banner = Some(parsed);
            bt.is_captured_hash_dirty = false;
        }
        update_traceability_ui(&state, &widgets);
        assert!(widgets
            .lbl_serial_git_match
            .text()
            .contains("Running firmware matches loaded branch"));
    }

    let _ = std::fs::remove_dir_all(&temp_dir);
}
