use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use stakhal_core::adapter::{
    load_manifest_from_dir, resolve_adapter_with_manifest, DetectionOutcome, ProjectManifest,
};
use stakhal_core::ioc::discovery::discover_project_files;
use stakhal_core::ir::schema::load_project;

use crate::append_log_text;
use crate::config::{load_app_config_with_warning, save_app_config};
use crate::state::{AppState, AppWidgets};
use crate::toolchain;
use crate::ui::main_panel::{
    append_staggered_row, clear_list_box, create_peripheral_row, create_region_row,
};
use crate::update_quick_send_buttons;
use crate::update_traceability_ui;

fn detect_project_adapter_and_manifest(
    dir: &Path,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) -> (Option<String>, Option<ProjectManifest>) {
    let registry = state.borrow().project.borrow().adapter_registry.clone();

    let mut manifest_opt: Option<ProjectManifest> = None;
    let mut manifest_error: Option<String> = None;
    let mut warnings: Vec<String> = Vec::new();

    match load_manifest_from_dir(dir) {
        Ok(Some(parsed)) => {
            warnings = parsed.warnings;
            for w in &warnings {
                append_log_text(&widgets.build_log_view, &format!("[MANIFEST WARNING] {w}"));
            }
            if !warnings.is_empty() {
                widgets
                    .toast_overlay
                    .add_toast(adw::Toast::new(&warnings[0]));
            }
            if let Err(err) = parsed.manifest.validate_with_registry(&registry) {
                let msg = format!("Invalid stakhal.toml: {err}");
                manifest_error = Some(msg.clone());
                append_log_text(&widgets.build_log_view, &format!("[MANIFEST ERROR] {msg}"));
                widgets.toast_overlay.add_toast(adw::Toast::new(&msg));
            } else {
                manifest_opt = Some(parsed.manifest);
            }
        }
        Ok(None) => {}
        Err(err) => {
            let msg = format!("Failed to parse stakhal.toml: {err}");
            manifest_error = Some(msg.clone());
            append_log_text(&widgets.build_log_view, &format!("[MANIFEST ERROR] {msg}"));
            widgets.toast_overlay.add_toast(adw::Toast::new(&msg));
        }
    }

    let selection = resolve_adapter_with_manifest(&registry, dir, manifest_opt.as_ref());
    let selected_id = selection.adapter.as_ref().map(|a| a.id().to_string());

    match &selection.outcome {
        DetectionOutcome::Ambiguous {
            top_confidence,
            candidates,
        } => {
            let names: Vec<String> = candidates
                .iter()
                .map(|c| format!("{} ({})", c.display_name, c.adapter_id))
                .collect();
            let msg = format!(
                "Ambiguous adapters at {} confidence: {}. Set `adapter = \"...\"` in stakhal.toml.",
                top_confidence.as_str(),
                names.join(", ")
            );
            append_log_text(
                &widgets.build_log_view,
                &format!("[ADAPTER AMBIGUOUS] {msg}"),
            );
            widgets.toast_overlay.add_toast(adw::Toast::new(&msg));
        }
        DetectionOutcome::NoneFound => {
            let msg = "No project adapter matched this directory.".to_string();
            append_log_text(&widgets.build_log_view, &format!("[ADAPTER] {msg}"));
            widgets.toast_overlay.add_toast(adw::Toast::new(&msg));
        }
        DetectionOutcome::Unique(_) => {}
    }

    crate::ui::main_panel::apply_adapter_badge_to_label(
        &widgets.lbl_adapter_badge,
        Some(&selection.outcome),
        selection.from_manifest_override,
    );

    {
        let st = state.borrow();
        let mut proj = st.project.borrow_mut();
        proj.adapter_selection = Some(selection.outcome);
        proj.selected_adapter_id = selected_id.clone();
        proj.project_manifest = manifest_opt.clone();
        proj.manifest_error = manifest_error;
        proj.manifest_warnings = warnings;
    }

    (selected_id, manifest_opt)
}

fn update_build_plan_state(
    dir: &Path,
    adapter_id: Option<&str>,
    manifest: Option<&ProjectManifest>,
    state: &Rc<RefCell<AppState>>,
) -> bool {
    let adapter_arc = {
        let st = state.borrow();
        let proj = st.project.borrow();
        adapter_id.and_then(|id| proj.adapter_registry.get(id))
    };
    let build_plan =
        toolchain::builder::build_plan_for_project(adapter_arc.as_deref(), manifest, dir);
    let build_sys = toolchain::builder::detect_build_system(dir);
    let has_build_sys = !build_plan.commands.is_empty() || build_sys.is_some();
    let has_makefile = dir.join("Makefile").is_file() || dir.join("makefile").is_file();

    {
        let st = state.borrow();
        let mut bt = st.build_trace.borrow_mut();
        bt.has_makefile = has_makefile;
        bt.has_build_system = has_build_sys;
        bt.detected_build_system = build_sys;
        bt.current_build_plan = Some(build_plan);
    }

    has_build_sys
}

pub fn try_discover_folder(dir: &Path, state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let (adapter_id, manifest) = detect_project_adapter_and_manifest(dir, state, widgets);
    let has_build_sys =
        update_build_plan_state(dir, adapter_id.as_deref(), manifest.as_ref(), state);
    let discovery_res = discover_project_files(dir);

    {
        let st = state.borrow();
        {
            let mut proj = st.project.borrow_mut();
            proj.project_dir = Some(dir.to_path_buf());
            proj.loaded_git_context = None;
            proj.current_git_context = None;
            proj.local_branches.clear();
            proj.git_refresh_gen = proj.git_refresh_gen.wrapping_add(1);
            match &discovery_res {
                Ok((ioc_path, main_c_path)) => {
                    proj.discovered_ioc = Some(ioc_path.clone());
                    proj.discovered_main_c = Some(main_c_path.clone());
                }
                Err(_) => {
                    proj.discovered_ioc = None;
                    proj.discovered_main_c = None;
                }
            }
        }
    }

    widgets
        .lbl_discovered_dir
        .set_text(&dir.display().to_string());
    widgets.btn_build.set_sensitive(has_build_sys);
    widgets.btn_build_flash.set_sensitive(has_build_sys);

    match discovery_res {
        Ok((ioc_path, main_c_path)) => {
            widgets
                .lbl_ioc_path
                .set_text(&format!("IOC: {}", ioc_path.display()));
            widgets
                .lbl_main_c_path
                .set_text(&format!("Main C: {}", main_c_path.display()));
            widgets.btn_load.set_sensitive(true);
        }
        Err(err) => {
            widgets
                .toast_overlay
                .add_toast(adw::Toast::new(&format!("Discovery Error: {}", err)));
            widgets.lbl_ioc_path.set_text("IOC Path: N/A");
            widgets.lbl_main_c_path.set_text("Main C Path: N/A");
            widgets.btn_load.set_sensitive(false);
        }
    }

    update_traceability_ui(state, widgets);
    refresh_git_context_ui(dir, false, state, widgets);
}

/// Asynchronously read `GitContext` and branch list on a worker thread, store in
/// `ProjectState`, and update the header badge UI, discarding stale results if `project_dir` changed.
pub fn refresh_git_context_ui(
    dir: &Path,
    update_loaded_baseline: bool,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) {
    let dir_buf = dir.to_path_buf();
    let expected_gen = {
        let st = state.borrow();
        let mut proj = st.project.borrow_mut();
        proj.git_refresh_gen = proj.git_refresh_gen.wrapping_add(1);
        proj.git_refresh_gen
    };

    let state_cb = Rc::clone(state);
    let widgets_cb = Rc::clone(widgets);
    let expected_dir = dir_buf.clone();
    toolchain::git::spawn_git_task(
        move || toolchain::git::read_project_git_snapshot(&dir_buf),
        move |snapshot| {
            let (ctx_opt, loaded_opt, branches) = {
                let st = state_cb.borrow();
                let mut proj = st.project.borrow_mut();
                if proj.git_refresh_gen != expected_gen
                    || proj.project_dir.as_deref() != Some(expected_dir.as_path())
                {
                    return;
                }
                proj.current_git_context = snapshot.context.clone();
                if update_loaded_baseline {
                    proj.loaded_git_context = snapshot.context.clone();
                    if let Some(branch) = snapshot.context.as_ref().and_then(|c| c.branch.as_ref())
                    {
                        crate::config::save_project_branch(
                            &expected_dir.display().to_string(),
                            branch,
                        );
                    }
                }
                proj.local_branches = snapshot.branches.clone();
                let has_loaded_proj = proj.loaded_project.is_some();
                (
                    snapshot.context,
                    if has_loaded_proj {
                        proj.loaded_git_context.clone()
                    } else {
                        None
                    },
                    snapshot.branches,
                )
            };
            crate::ui::main_panel::apply_git_badge_to_label(
                &widgets_cb.git_widgets.lbl_git_badge,
                ctx_opt.as_ref(),
            );
            crate::ui::main_panel::populate_branch_dropdown(
                &widgets_cb.git_widgets,
                &branches,
                ctx_opt.as_ref(),
            );
            let diverged = if update_loaded_baseline {
                None
            } else {
                crate::ui::main_panel::has_git_context_diverged(
                    loaded_opt.as_ref(),
                    ctx_opt.as_ref(),
                )
            };
            crate::ui::main_panel::apply_stale_banner_ui(
                &widgets_cb.git_widgets,
                diverged.as_deref(),
            );
        },
    );
}

/// Synchronous badge update from currently stored `ProjectState` git context.
pub fn update_git_header_from_state(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let (ctx, diverged) = {
        let st = state.borrow();
        let proj = st.project.borrow();
        let ctx = proj
            .current_git_context
            .as_ref()
            .or(proj.loaded_git_context.as_ref())
            .cloned();
        let div = if proj.loaded_project.is_some() {
            crate::ui::main_panel::has_git_context_diverged(
                proj.loaded_git_context.as_ref(),
                proj.current_git_context.as_ref(),
            )
        } else {
            None
        };
        (ctx, div)
    };
    crate::ui::main_panel::apply_git_badge_to_label(
        &widgets.git_widgets.lbl_git_badge,
        ctx.as_ref(),
    );
    crate::ui::main_panel::apply_stale_banner_ui(&widgets.git_widgets, diverged.as_deref());
}

pub fn do_load_project(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let (ioc_path, main_c_path, dir_path) = {
        let st = state.borrow();
        let proj = st.project.borrow();

        match (
            &proj.discovered_ioc,
            &proj.discovered_main_c,
            &proj.project_dir,
        ) {
            (Some(i), Some(m), Some(d)) => (i.clone(), m.clone(), d.clone()),
            _ => {
                widgets
                    .toast_overlay
                    .add_toast(adw::Toast::new("[ERROR] Project files not selected"));
                return;
            }
        }
    };

    save_app_config(&dir_path.display().to_string());
    crate::ui::setup_serial::stop_and_reset_hil_runner(state, widgets);

    let (selected_adapter_id, manifest) =
        detect_project_adapter_and_manifest(&dir_path, state, widgets);

    let has_build_sys = update_build_plan_state(
        &dir_path,
        selected_adapter_id.as_deref(),
        manifest.as_ref(),
        state,
    );
    widgets.btn_build.set_sensitive(has_build_sys);
    widgets.btn_build_flash.set_sensitive(has_build_sys);

    let load_res = if let Some(ref adapter_id) = selected_adapter_id {
        let adapter_opt = state
            .borrow()
            .project
            .borrow()
            .adapter_registry
            .get(adapter_id);
        match adapter_opt {
            Some(adapter) => adapter
                .load_hardware_model(&dir_path)
                .map(|m| m.project)
                .map_err(|e| e.to_string()),
            None => load_project(&ioc_path, &main_c_path).map_err(|e| e.to_string()),
        }
    } else {
        load_project(&ioc_path, &main_c_path).map_err(|e| e.to_string())
    };

    match load_res {
        Ok(project) => {
            apply_loaded_project(project, &main_c_path, state, widgets);
            refresh_git_context_ui(&dir_path, true, state, widgets);
        }

        Err(err) => {
            widgets.btn_nucleo_pinout.set_sensitive(false);
            widgets
                .btn_nucleo_pinout
                .set_tooltip_text(Some("Nucleo Pinout visualizer is F446RE-only for now"));
            let mod_string_list = gtk4::StringList::new(&["All Modules"]);
            widgets
                .combo_pinout_module
                .set_model(Some(&mod_string_list));
            widgets.combo_pinout_module.set_selected(0);
            widgets.combo_pinout_module.set_sensitive(false);
            state.borrow().with_canvas_state_mut(|c| {
                c.selected_pinout_module = None;
                c.hovered_pinout_pin = None;
                c.hovered_pinout_mouse = None;
                c.pin_hover_amounts.clear();
                c.pin_hover_last_step = None;
                c.hovered_state_node = None;
                c.node_hover_amounts.clear();
                c.node_hover_last_step = None;
                c.state_diagram_layout = None;
                c.state_diagram_error = None;
            });
            widgets
                .toast_overlay
                .add_toast(adw::Toast::new(&format!("[ERROR] Load Error: {}", err)));
        }
    }

    update_traceability_ui(state, widgets);
}

pub fn apply_loaded_project(
    project: stakhal_core::ir::schema::Project,
    main_c_path: &Path,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) {
    crate::ui::setup_serial::stop_and_reset_hil_runner(state, widgets);
    widgets
        .lbl_project_name
        .set_text(&format!("NAME: {}", project.meta.name));
    widgets
        .lbl_mcu_family
        .set_text(&format!("FAMILY: {}", project.meta.mcu_family));
    widgets
        .lbl_mcu_name
        .set_text(&format!("MCU: {}", project.meta.mcu_name));

    widgets
        .lbl_periph_header
        .set_text(&format!("[ PERIPHERALS ({}) ]", project.peripherals.len()));

    let mut total_regions = project.user_regions.len();
    if project.loop_body.is_some() {
        total_regions += 1;
    }
    widgets
        .lbl_region_header
        .set_text(&format!("[ USER REGIONS ({}) ]", total_regions));

    clear_list_box(&widgets.list_peripherals);
    clear_list_box(&widgets.list_user_regions);

    let total_peripherals = project.peripherals.len();
    for (idx, p) in project.peripherals.iter().enumerate() {
        let row = create_peripheral_row(&p.name, p.mode.as_deref(), p.parameters.len());
        append_staggered_row(&widgets.list_peripherals, &row, idx, total_peripherals);
    }

    for (idx, r) in project.user_regions.iter().enumerate() {
        let row = create_region_row(
            &r.tag,
            r.byte_range.0,
            r.byte_range.1,
            r.line_range.0,
            r.line_range.1,
            false,
        );
        append_staggered_row(&widgets.list_user_regions, &row, idx, total_regions);
    }

    if let Some(ref lb) = project.loop_body {
        let row = create_region_row(
            &lb.tag,
            lb.byte_range.0,
            lb.byte_range.1,
            lb.line_range.0,
            lb.line_range.1,
            true,
        );
        append_staggered_row(
            &widgets.list_user_regions,
            &row,
            project.user_regions.len(),
            total_regions,
        );
    }

    let is_f446 = project.meta.mcu_name.to_uppercase().contains("F446");
    let project_modules = project.modules.clone();

    // Setup state machines
    let sm_names: Vec<String> = if project.state_machines.is_empty() {
        vec!["NO STATE MACHINES DETECTED".to_string()]
    } else {
        project
            .state_machines
            .iter()
            .map(|sm| sm.display_name.clone())
            .collect()
    };
    let sm_str_refs: Vec<&str> = sm_names.iter().map(|s| s.as_str()).collect();
    let string_list = gtk4::StringList::new(&sm_str_refs);
    widgets.combo_state_machine.set_model(Some(&string_list));
    widgets.combo_state_machine.set_selected(0);

    if !project.state_machines.is_empty() {
        let sm = project.state_machines[0].clone();
        match stakhal_core::graph::compute_state_machine_layout(&sm) {
            Ok(layout) => {
                let w = layout.width as i32;
                let h = layout.height as i32;

                {
                    state.borrow().with_canvas_state_mut(|st| {
                        st.selected_state_machine = 0;
                        st.selected_state_node = None;
                        st.hovered_state_node = None;
                        st.node_hover_amounts.clear();
                        st.node_hover_last_step = None;
                        st.diagram_bounds = (w, h);
                        let mut pos = std::collections::HashMap::new();
                        for (id, n) in &layout.nodes {
                            pos.insert(id.clone(), (n.x, n.y));
                        }
                        st.state_node_positions = pos;
                        st.state_diagram_layout = Some(layout);
                        st.state_diagram_error = None;
                        st.diagram_needs_fit = true;
                    });
                    state.borrow().project.borrow_mut().loaded_project = Some(project);
                }

                widgets.diagram_drawing_area.set_content_width(w);
                widgets.diagram_drawing_area.set_content_height(h);
                widgets.btn_call_graph.set_sensitive(true);

                if !sm.ambiguous_transitions.is_empty() {
                    let notes: Vec<_> = sm
                        .ambiguous_transitions
                        .iter()
                        .map(|a| format!("(any state) -> {} [{}]", a.target, a.guard))
                        .collect();
                    widgets.lbl_selected_info.set_text(&format!(
                        "NOTE: {} Ambiguous Transition(s): {}",
                        sm.ambiguous_transitions.len(),
                        notes.join(", ")
                    ));
                } else {
                    widgets
                        .lbl_selected_info
                        .set_text("Select a state node to inspect transitions and guard triggers.");
                }
                widgets.diagram_drawing_area.queue_draw();
            }
            Err(err) => {
                let msg = err.to_string();
                {
                    state.borrow().with_canvas_state_mut(|st| {
                        st.selected_state_machine = 0;
                        st.selected_state_node = None;
                        st.hovered_state_node = None;
                        st.node_hover_amounts.clear();
                        st.node_hover_last_step = None;
                        st.diagram_bounds = (0, 0);
                        st.state_node_positions.clear();
                        st.state_diagram_layout = None;
                        st.state_diagram_error = Some(msg.clone());
                        st.diagram_needs_fit = false;
                    });
                    state.borrow().project.borrow_mut().loaded_project = Some(project);
                }

                widgets.diagram_drawing_area.set_content_width(0);
                widgets.diagram_drawing_area.set_content_height(0);
                widgets.btn_call_graph.set_sensitive(true);
                widgets
                    .lbl_selected_info
                    .set_text(&format!("ERROR: {}", msg));
                widgets
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!("[ERROR] {}", msg)));
                append_log_text(&widgets.build_log_view, &format!("[ERROR] {}", msg));
                widgets.diagram_drawing_area.queue_draw();
            }
        }
    } else {
        {
            state.borrow().with_canvas_state_mut(|st| {
                st.hovered_state_node = None;
                st.node_hover_amounts.clear();
                st.node_hover_last_step = None;
                st.state_diagram_layout = None;
                st.state_diagram_error = None;
            });
            state.borrow().project.borrow_mut().loaded_project = Some(project);
        }
        widgets.btn_call_graph.set_sensitive(false);
        widgets
            .lbl_selected_info
            .set_text("No application state machines detected in current project.");
    }

    if is_f446 {
        widgets.btn_nucleo_pinout.set_sensitive(true);
        widgets
            .btn_nucleo_pinout
            .set_tooltip_text(Some("View Nucleo-F446RE Physical Connector Pinout"));

        let mut mod_names = vec!["All Modules".to_string()];
        if project_modules.len() > 1 {
            mod_names.extend(project_modules.clone());
        }
        let mod_str_refs: Vec<&str> = mod_names.iter().map(|s| s.as_str()).collect();
        let mod_string_list = gtk4::StringList::new(&mod_str_refs);
        widgets
            .combo_pinout_module
            .set_model(Some(&mod_string_list));
        widgets.combo_pinout_module.set_selected(0);
        widgets
            .combo_pinout_module
            .set_sensitive(project_modules.len() > 1);

        state.borrow().with_canvas_state_mut(|c| {
            c.selected_pinout_module = None;
            c.hovered_pinout_pin = None;
            c.hovered_pinout_mouse = None;
            c.pin_hover_amounts.clear();
            c.pin_hover_last_step = None;
        });
    } else {
        widgets.btn_nucleo_pinout.set_sensitive(false);
        widgets
            .btn_nucleo_pinout
            .set_tooltip_text(Some("Nucleo Pinout visualizer is F446RE-only for now"));
        let mod_string_list = gtk4::StringList::new(&["All Modules"]);
        widgets
            .combo_pinout_module
            .set_model(Some(&mod_string_list));
        widgets.combo_pinout_module.set_selected(0);
        widgets.combo_pinout_module.set_sensitive(false);
        state.borrow().with_canvas_state_mut(|c| {
            c.selected_pinout_module = None;
            c.hovered_pinout_pin = None;
            c.hovered_pinout_mouse = None;
            c.pin_hover_amounts.clear();
            c.pin_hover_last_step = None;
        });
    }
    widgets.pinout_drawing_area.queue_draw();

    // Auto-detect console UART and baud rate
    if let Some(uart_info) = stakhal_core::source::detect_console_uart(main_c_path) {
        append_log_text(
            &widgets.build_log_view,
            &format!(
                "[SERIAL] Auto-detected console UART: {} @ {} baud",
                uart_info.uart_instance, uart_info.baud_rate
            ),
        );
        if let Some(pos) = crate::toolchain::serial::COMMON_BAUD_RATES
            .iter()
            .position(|&b| b == uart_info.baud_rate)
        {
            widgets.combo_baud.set_selected(pos as u32);
        }
        {
            let st = state.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.selected_serial_baud = uart_info.baud_rate;
            ser.detected_console_uart = Some(uart_info);
        }
    }
    update_quick_send_buttons(main_c_path, state, widgets);

    widgets
        .toast_overlay
        .add_toast(adw::Toast::new("[OK] Project loaded successfully"));
}

fn open_select_folder_dialog(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let dialog = gtk4::FileChooserNative::builder()
        .title("Select STM32 Project Directory")
        .action(gtk4::FileChooserAction::SelectFolder)
        .modal(true)
        .transient_for(&widgets.window)
        .build();

    let state_dialog = Rc::clone(state);
    let widgets_dialog = Rc::clone(widgets);
    // Keep the native dialog alive until a response arrives, then release it.
    let dialog_holder = Rc::new(RefCell::new(Some(dialog.clone())));
    dialog.connect_response(move |d, resp| {
        let _keep_alive = dialog_holder.borrow_mut().take();
        if resp == gtk4::ResponseType::Accept {
            if let Some(folder) = d.file() {
                if let Some(path) = folder.path() {
                    try_discover_folder(&path, &state_dialog, &widgets_dialog);
                }
            }
        }
    });
    dialog.show();
}

pub fn setup_project_handlers(
    btn_browse: &gtk4::Button,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) {
    let state_browse = Rc::clone(state);
    let widgets_browse = Rc::clone(widgets);
    btn_browse.connect_clicked(move |_| {
        open_select_folder_dialog(&state_browse, &widgets_browse);
    });

    let state_load = Rc::clone(state);
    let widgets_load = Rc::clone(widgets);
    widgets.btn_load.connect_clicked(move |_| {
        do_load_project(&state_load, &widgets_load);
    });

    let state_reload = Rc::clone(state);
    let widgets_reload = Rc::clone(widgets);
    widgets
        .git_widgets
        .btn_stale_reload
        .connect_clicked(move |_| {
            do_load_project(&state_reload, &widgets_reload);
        });

    let state_focus = Rc::clone(state);
    let widgets_focus = Rc::clone(widgets);
    widgets.window.connect_is_active_notify(move |win| {
        if !win.is_active() {
            return;
        }
        let dir_opt = {
            let st = state_focus.borrow();
            if st.build_trace.borrow().build_in_progress {
                return;
            }
            let proj = st.project.borrow();
            proj.project_dir.clone()
        };
        if let Some(dir) = dir_opt {
            refresh_git_context_ui(&dir, false, &state_focus, &widgets_focus);
        }
    });

    // Safe Branch Switcher Dropdown
    let state_branch = Rc::clone(state);
    let widgets_branch = Rc::clone(widgets);
    widgets
        .git_widgets
        .combo_git_branches
        .connect_selected_notify(move |cb| {
            if widgets_branch.git_widgets.updating_git_branches.get() {
                return;
            }
            let sel_idx = cb.selected();
            let chosen = cb
                .model()
                .and_then(|m| m.downcast::<gtk4::StringList>().ok())
                .and_then(|sl| sl.string(sel_idx))
                .map(|s| s.to_string());
            let Some(branch_name) = chosen else {
                return;
            };
            if branch_name == "No Branches" || branch_name.starts_with("(detached @") {
                return;
            }

            let (dir_opt, current_ctx, branches, build_busy) = {
                let st = state_branch.borrow();
                let proj = st.project.borrow();
                let busy = st.build_trace.borrow().build_in_progress;
                (
                    proj.project_dir.clone(),
                    proj.current_git_context.clone(),
                    proj.local_branches.clone(),
                    busy,
                )
            };

            if build_busy {
                widgets_branch.toast_overlay.add_toast(adw::Toast::new(
                    "Cannot switch branch while a build is active",
                ));
                crate::ui::main_panel::populate_branch_dropdown(
                    &widgets_branch.git_widgets,
                    &branches,
                    current_ctx.as_ref(),
                );
                return;
            }

            if current_ctx
                .as_ref()
                .is_some_and(|c| !c.detached && c.branch.as_deref() == Some(branch_name.as_str()))
            {
                return;
            }

            let Some(dir) = dir_opt else {
                return;
            };

            cb.set_sensitive(false);
            let st_cb = Rc::clone(&state_branch);
            let wg_cb = Rc::clone(&widgets_branch);
            let dir_worker = dir.clone();
            let branch_worker = branch_name.clone();
            toolchain::git::spawn_git_task(
                move || toolchain::git::checkout_branch_safe(&dir_worker, &branch_worker),
                move |outcome| {
                    wg_cb.git_widgets.combo_git_branches.set_sensitive(true);
                    match outcome {
                        toolchain::git::BranchCheckoutOutcome::Switched(new_ctx) => {
                            append_log_text(
                                &wg_cb.build_log_view,
                                &format!(
                                    "[GIT] Checked out `{}` — reloading project from disk.",
                                    new_ctx.format_summary()
                                ),
                            );
                            wg_cb.toast_overlay.add_toast(adw::Toast::new(&format!(
                                "Switched to `{}` — reloading project",
                                new_ctx.branch_or_detached_label()
                            )));
                            do_load_project(&st_cb, &wg_cb);
                        }
                        toolchain::git::BranchCheckoutOutcome::RefusedDirtyTree(msg) => {
                            append_log_text(&wg_cb.build_log_view, &format!("[GIT REFUSED] {msg}"));
                            wg_cb.toast_overlay.add_toast(adw::Toast::new(&msg));
                            let (branches, ctx) = {
                                let st = st_cb.borrow();
                                let proj = st.project.borrow();
                                (
                                    proj.local_branches.clone(),
                                    proj.current_git_context.clone(),
                                )
                            };
                            crate::ui::main_panel::populate_branch_dropdown(
                                &wg_cb.git_widgets,
                                &branches,
                                ctx.as_ref(),
                            );
                        }
                        toolchain::git::BranchCheckoutOutcome::Failed(err) => {
                            append_log_text(&wg_cb.build_log_view, &format!("[GIT ERROR] {err}"));
                            wg_cb.toast_overlay.add_toast(adw::Toast::new(&err));
                            let (branches, ctx) = {
                                let st = st_cb.borrow();
                                let proj = st.project.borrow();
                                (
                                    proj.local_branches.clone(),
                                    proj.current_git_context.clone(),
                                )
                            };
                            crate::ui::main_panel::populate_branch_dropdown(
                                &wg_cb.git_widgets,
                                &branches,
                                ctx.as_ref(),
                            );
                        }
                    }
                },
            );
        });
}

pub fn check_last_project(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let (config, warning) = load_app_config_with_warning();
    if let Some(msg) = warning {
        append_log_text(&widgets.build_log_view, &format!("[CONFIG WARNING] {msg}"));
        widgets.toast_overlay.add_toast(adw::Toast::new(&msg));
    }
    if let Some(dir_str) = config.project_dir {
        let saved_branch = config.project_branches.get(&dir_str).cloned();
        let path = PathBuf::from(&dir_str);
        if path.exists() {
            try_discover_folder(&path, state, widgets);
            if let Some(ref expected_branch) = saved_branch {
                append_log_text(
                    &widgets.build_log_view,
                    &format!("[CONFIG] Last used branch for project: {}", expected_branch),
                );
            }
        }
    }
}
