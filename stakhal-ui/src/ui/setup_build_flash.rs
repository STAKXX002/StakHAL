use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use crate::append_log_text;
use crate::state::{AppState, AppWidgets};
use crate::toolchain;
use crate::{update_build_status, StatusKind};

pub fn setup_build_flash_handlers(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    // Connect Clear Console Button
    let state_clear = Rc::clone(state);
    let log_view_clear = widgets.build_log_view.clone();
    let status_clear = widgets.lbl_build_status.clone();
    let area_flash_clear = widgets.area_flash_verify.clone();
    widgets.btn_clear_log.connect_clicked(move |_| {
        log_view_clear.buffer().set_text("");
        update_build_status(&status_clear, "IDLE", StatusKind::Idle);
        {
            let st = state_clear.borrow();
            let mut bt = st.build_trace.borrow_mut();
            bt.flash_verify_start = None;
        }
        area_flash_clear.queue_draw();
    });

    // Connect Build Button (compile only, no flash)
    let state_b = Rc::clone(state);
    let widgets_b = Rc::clone(widgets);
    widgets.btn_build.connect_clicked(move |_| {
        execute_build_pipeline(false, &state_b, &widgets_b);
    });

    // Connect Build & Flash Button
    let state_bf = Rc::clone(state);
    let widgets_bf = Rc::clone(widgets);
    widgets.btn_build_flash.connect_clicked(move |_| {
        execute_build_pipeline(true, &state_bf, &widgets_bf);
    });

    // Connect Enable Build Traceability Button
    let state_trace = Rc::clone(state);
    let widgets_trace = Rc::clone(widgets);
    widgets.btn_enable_traceability.connect_clicked(move |_| {
        let (project_dir, main_c_path, target_override) = {
            let st = state_trace.borrow();
            let proj = st.project.borrow();
            match (&proj.project_dir, &proj.discovered_main_c) {
                (Some(d), Some(m)) => (d.clone(), m.clone(), proj.target_override.clone()),
                _ => return,
            }
        };

        if !toolchain::traceability::is_git_repository(&project_dir) {
            widgets_trace
                .toast_overlay
                .add_toast(adw::Toast::new("Cannot enable traceability: project is not inside a Git repository"));
            return;
        }

        let target = toolchain::traceability::resolve_target_for_project_with_override(
            &project_dir,
            target_override.as_deref(),
        );

        if toolchain::traceability::is_traceability_enabled_in_source_for_target(&main_c_path, &target) {
            widgets_trace
                .toast_overlay
                .add_toast(adw::Toast::new("Build traceability is already enabled in main.c"));
            return;
        }

        let diff_preview =
            toolchain::traceability::generate_traceability_diff_preview_for_target(&main_c_path, &target);

        let preview_view = gtk4::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(12)
            .right_margin(12)
            .build();
        preview_view.buffer().set_text(&diff_preview);

        let preview_scrolled = gtk4::ScrolledWindow::builder()
            .min_content_height(140)
            .max_content_height(240)
            .child(&preview_view)
            .css_classes(vec!["card".to_string()])
            .build();

        let state_dlg = Rc::clone(&state_trace);
        let widgets_dlg = Rc::clone(&widgets_trace);
        let dir_clone = project_dir.clone();
        let main_c_clone = main_c_path.clone();
        let target_clone = target.clone();

        present_message_dialog(
            &widgets_trace.window,
            "Enable Build Traceability",
            "StakHAL can insert the build-info header include and boot banner printf into CubeMX user code regions in main.c.\n\nReview the exact changes below before applying:",
            Some(preview_scrolled.upcast_ref()),
            &[
                ("Cancel", gtk4::ResponseType::Cancel),
                ("Enable & Insert", gtk4::ResponseType::Accept),
            ],
            Some(gtk4::ResponseType::Accept),
            move |resp| {
                if resp == gtk4::ResponseType::Accept {
                    match toolchain::traceability::insert_traceability_into_source_for_target(
                        &main_c_clone,
                        &dir_clone,
                        &target_clone,
                    ) {
                        Ok(()) => {
                            append_log_text(
                                &widgets_dlg.build_log_view,
                                &format!(
                                    "[TRACEABILITY] Successfully inserted build info into {}",
                                    main_c_clone.display()
                                ),
                            );
                            widgets_dlg.toast_overlay.add_toast(
                                adw::Toast::new("Build traceability enabled in main.c"),
                            );
                            update_traceability_ui(&state_dlg, &widgets_dlg);
                        }
                        Err(err) => {
                            append_log_text(
                                &widgets_dlg.build_log_view,
                                &format!("[TRACEABILITY ERROR] Failed to insert build info: {}", err),
                            );
                            widgets_dlg
                                .toast_overlay
                                .add_toast(adw::Toast::new(&format!("Error: {}", err)));
                        }
                    }
                }
            },
        );
    });
}

fn present_message_dialog<S, F>(
    parent: &adw::ApplicationWindow,
    heading: &str,
    body: &str,
    extra_child: Option<&gtk4::Widget>,
    responses: &[(S, gtk4::ResponseType)],
    suggested_response: Option<gtk4::ResponseType>,
    on_response: F,
) where
    S: AsRef<str>,
    F: Fn(gtk4::ResponseType) + 'static,
{
    let dialog = gtk4::MessageDialog::builder()
        .text(heading)
        .secondary_text(body)
        .buttons(gtk4::ButtonsType::None)
        .modal(true)
        .transient_for(parent)
        .build();

    if let Some(child) = extra_child {
        if let Ok(area) = dialog.message_area().downcast::<gtk4::Box>() {
            area.append(child);
        }
    }

    for (label, response_id) in responses {
        dialog.add_button(label.as_ref(), *response_id);
    }

    if let Some(suggested) = suggested_response {
        if let Some(widget) = dialog.widget_for_response(suggested) {
            widget.add_css_class("suggested-action");
        }
    }

    // Keep the dialog alive until a response arrives, then destroy and release it.
    let dialog_holder = Rc::new(RefCell::new(Some(dialog.clone())));
    dialog.connect_response(move |d, resp| {
        let _keep_alive = dialog_holder.borrow_mut().take();
        d.destroy();
        on_response(resp);
    });
    dialog.present();
}

fn finish_build_pipeline_idle(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let has_build_system = {
        let st = state.borrow();
        let mut bt = st.build_trace.borrow_mut();
        bt.build_in_progress = false;
        bt.has_build_system
    };
    widgets.btn_build.set_sensitive(has_build_system);
    widgets.btn_build_flash.set_sensitive(has_build_system);
    update_traceability_ui(state, widgets);
}

pub fn execute_build_pipeline(
    flash_after_build: bool,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) {
    let (dir, build_sys, adapter_opt, manifest_opt) = {
        let st = state.borrow();
        let mut bt = st.build_trace.borrow_mut();
        if bt.build_in_progress {
            return;
        }

        let proj = st.project.borrow();
        let dir = match &proj.project_dir {
            Some(d) => d.clone(),
            None => return,
        };
        let adapter_opt = proj
            .selected_adapter_id
            .as_deref()
            .and_then(|id| proj.adapter_registry.get(id));
        let manifest_opt = proj.project_manifest.clone();
        let build_sys = bt.detected_build_system.clone();
        if build_sys.is_none()
            && bt
                .current_build_plan
                .as_ref()
                .is_none_or(|p| p.commands.is_empty())
        {
            return;
        }
        bt.build_in_progress = true;
        bt.flash_verify_start = None;
        (dir, build_sys, adapter_opt, manifest_opt)
    };

    widgets.area_flash_verify.queue_draw();

    widgets.btn_build.set_sensitive(false);
    widgets.btn_build_flash.set_sensitive(false);
    widgets.btn_enable_traceability.set_sensitive(false);
    update_build_status(&widgets.lbl_build_status, "BUILDING...", StatusKind::Active);

    if flash_after_build {
        crate::ui::setup_serial::stop_and_reset_hil_runner(state, widgets);
    }

    let build_plan = toolchain::builder::build_plan_for_project(
        adapter_opt.as_deref(),
        manifest_opt.as_ref(),
        &dir,
    );
    state.borrow().build_trace.borrow_mut().current_build_plan = Some(build_plan.clone());

    let primary_cmd = match build_plan.commands.first() {
        Some(spec) => spec,
        None => {
            append_log_text(
                &widgets.build_log_view,
                "[ERROR] No build command configured by adapter or manifest.",
            );
            update_build_status(&widgets.lbl_build_status, "BUILD FAILED", StatusKind::Error);
            finish_build_pipeline_idle(state, widgets);
            return;
        }
    };
    if let Err(err) = toolchain::builder::check_command_on_path(primary_cmd) {
        append_log_text(&widgets.build_log_view, &format!("[ERROR] {}", err));
        update_build_status(&widgets.lbl_build_status, "BUILD FAILED", StatusKind::Error);
        finish_build_pipeline_idle(state, widgets);
        return;
    }

    let (cmd, args, exec_dir) = (
        primary_cmd.program.clone(),
        primary_cmd.args.clone(),
        primary_cmd.cwd.clone(),
    );

    let cfg_cmd_opt = build_plan
        .configure_commands
        .first()
        .filter(|spec| toolchain::builder::check_command_on_path(spec).is_ok())
        .map(|spec| (spec.program.clone(), spec.args.clone(), spec.cwd.clone()));
    if cfg_cmd_opt.is_some() {
        update_build_status(
            &widgets.lbl_build_status,
            "CONFIGURING...",
            StatusKind::Active,
        );
    }

    let build_label = build_plan
        .build_system_name
        .clone()
        .or_else(|| build_sys.as_ref().map(|bs| bs.display_name().to_string()))
        .unwrap_or_else(|| "Build".to_string());

    // Re-read git context asynchronously off the GTK main thread right before build/flash
    // so we never silently compile or flash against a stale branch/HEAD snapshot.
    let dir_git = dir.clone();
    let state_git = Rc::clone(state);
    let widgets_git = Rc::clone(widgets);
    toolchain::git::spawn_git_task(
        move || toolchain::git::read_project_git_snapshot(&dir_git),
        move |snapshot| {
            let (loaded_baseline, has_loaded_proj) = {
                let st = state_git.borrow();
                let mut proj = st.project.borrow_mut();
                if proj.project_dir.as_deref() == Some(dir.as_path()) {
                    proj.current_git_context = snapshot.context.clone();
                    proj.local_branches = snapshot.branches;
                }
                (
                    proj.loaded_git_context.clone(),
                    proj.loaded_project.is_some(),
                )
            };

            crate::ui::main_panel::apply_git_badge_to_label(
                &widgets_git.git_widgets.lbl_git_badge,
                snapshot.context.as_ref(),
            );

            let diverged = if has_loaded_proj {
                crate::ui::main_panel::has_git_context_diverged(
                    loaded_baseline.as_ref(),
                    snapshot.context.as_ref(),
                )
            } else {
                None
            };
            crate::ui::main_panel::apply_stale_banner_ui(
                &widgets_git.git_widgets,
                diverged.as_deref(),
            );

            if let Some(reason) = diverged {
                append_log_text(
                    &widgets_git.build_log_view,
                    &format!(
                        "[GIT STALE] {} Halting {} to prevent acting on stale project state. Please reload project.",
                        reason,
                        if flash_after_build { "Build & Flash" } else { "Build" }
                    ),
                );
                update_build_status(
                    &widgets_git.lbl_build_status,
                    "STALE RELOAD",
                    StatusKind::Error,
                );
                widgets_git.toast_overlay.add_toast(adw::Toast::new(
                    "Branch/HEAD changed since load — reload project before building",
                ));
                finish_build_pipeline_idle(&state_git, &widgets_git);

                let state_dlg = Rc::clone(&state_git);
                let widgets_dlg = Rc::clone(&widgets_git);
                present_message_dialog(
                    &widgets_git.window,
                    "Project View Is Stale",
                    &format!(
                        "{}\n\nReload the project so state machines, pinout, and command buttons match disk before building.",
                        reason
                    ),
                    None,
                    &[
                        ("Cancel", gtk4::ResponseType::Cancel),
                        ("Reload Project", gtk4::ResponseType::Accept),
                    ],
                    Some(gtk4::ResponseType::Accept),
                    move |resp| {
                        if resp == gtk4::ResponseType::Accept {
                            crate::ui::setup_project::do_load_project(&state_dlg, &widgets_dlg);
                        }
                    },
                );
                return;
            }

            if flash_after_build {
                if let Some((heading, body)) =
                    format_flash_confirmation_message(snapshot.context.as_ref())
                {
                    let state_dlg = Rc::clone(&state_git);
                    let widgets_dlg = Rc::clone(&widgets_git);
                    let cmd_c = cmd.clone();
                    let args_c = args.clone();
                    let exec_c = exec_dir.clone();
                    let dir_c = dir.clone();
                    let bs_c = build_sys.clone();
                    let label_c = build_label.clone();
                    let cfg_c = cfg_cmd_opt.clone();

                    present_message_dialog(
                        &widgets_git.window,
                        &heading,
                        &body,
                        None,
                        &[
                            ("Cancel", gtk4::ResponseType::Cancel),
                            ("Flash Anyway", gtk4::ResponseType::Accept),
                        ],
                        Some(gtk4::ResponseType::Cancel),
                        move |resp| {
                            if resp == gtk4::ResponseType::Accept {
                                append_log_text(
                                    &widgets_dlg.build_log_view,
                                    "[GIT] User confirmed Build & Flash with dirty/detached warning.",
                                );
                                proceed_configure_and_build(
                                    cmd_c.clone(),
                                    args_c.clone(),
                                    exec_c.clone(),
                                    dir_c.clone(),
                                    bs_c.clone(),
                                    label_c.clone(),
                                    cfg_c.clone(),
                                    true,
                                    &state_dlg,
                                    &widgets_dlg,
                                );
                            } else {
                                append_log_text(
                                    &widgets_dlg.build_log_view,
                                    "[FLASH] Cancelled by user during dirty/detached confirmation.",
                                );
                                update_build_status(
                                    &widgets_dlg.lbl_build_status,
                                    "CANCELLED",
                                    StatusKind::Idle,
                                );
                                finish_build_pipeline_idle(&state_dlg, &widgets_dlg);
                            }
                        },
                    );
                    return;
                }
            }

            proceed_configure_and_build(
                cmd,
                args,
                exec_dir,
                dir,
                build_sys,
                build_label,
                cfg_cmd_opt,
                flash_after_build,
                &state_git,
                &widgets_git,
            );
        },
    );
}

/// Return a confirmation prompt `(heading, body)` when flashing from a dirty tree or
/// detached `HEAD`, or `None` when flashing from a clean named branch or non-git folder.
pub fn format_flash_confirmation_message(
    git_ctx: Option<&stakhal_core::source::GitContext>,
) -> Option<(String, String)> {
    let ctx = git_ctx?;
    if !ctx.dirty && !ctx.detached {
        return None;
    }

    let mut reasons = Vec::new();
    if ctx.detached {
        reasons.push("repository is on a DETACHED HEAD");
    }
    if ctx.dirty {
        reasons.push("working tree has uncommitted changes");
    }
    let heading = if ctx.detached && ctx.dirty {
        "Confirm Flash (Detached HEAD & Dirty Tree)"
    } else if ctx.detached {
        "Confirm Flash (Detached HEAD)"
    } else {
        "Confirm Flash (Uncommitted Changes)"
    };
    let body = format!(
        "Target firmware is about to be built and flashed from:\n  Branch: {}\n  Commit: {} ({})\n\nWarning: {}.\nDo you want to proceed with Build & Flash?",
        ctx.branch_or_detached_label(),
        ctx.short_hash,
        ctx.full_hash,
        reasons.join(" and ")
    );
    Some((heading.to_string(), body))
}

#[allow(clippy::too_many_arguments)]
fn proceed_configure_and_build(
    cmd: String,
    args: Vec<String>,
    exec_dir: PathBuf,
    dir: PathBuf,
    build_sys: Option<toolchain::builder::BuildSystem>,
    build_label: String,
    cfg_cmd_opt: Option<(String, Vec<String>, PathBuf)>,
    flash_after_build: bool,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) {
    // Run unconfigured CMake projects off the GTK main thread before invoking build.
    if let Some((cfg_cmd, cfg_args, cfg_dir)) = cfg_cmd_opt {
        update_build_status(
            &widgets.lbl_build_status,
            "CONFIGURING...",
            StatusKind::Active,
        );
        append_log_text(
            &widgets.build_log_view,
            "============================================================",
        );
        append_log_text(
            &widgets.build_log_view,
            &format!(
                "[CONFIGURE] [{}] Running `{} {}` in {}",
                build_label,
                cfg_cmd,
                cfg_args.join(" "),
                cfg_dir.display()
            ),
        );
        append_log_text(
            &widgets.build_log_view,
            "============================================================",
        );

        let rx = toolchain::runner::spawn_streaming_process(cfg_cmd.clone(), cfg_args, cfg_dir);

        let state_timer = Rc::clone(state);
        let widgets_timer = Rc::clone(widgets);
        let dir_timer = dir.clone();
        let build_sys_timer = build_sys.clone();
        let build_label_timer = build_label.clone();

        glib::timeout_add_local(std::time::Duration::from_millis(25), move || {
            let mut finished = None;
            while let Ok(evt) = rx.try_recv() {
                match evt {
                    toolchain::runner::ProcessEvent::Line(line) => {
                        append_log_text(&widgets_timer.build_log_view, &line);
                    }
                    toolchain::runner::ProcessEvent::Finished(success, code) => {
                        finished = Some((success, code));
                    }
                    toolchain::runner::ProcessEvent::FailedToStart(err) => {
                        append_log_text(&widgets_timer.build_log_view, &format!("[ERROR] {}", err));
                    }
                    _ => {}
                }
            }

            if let Some((success, code)) = finished {
                if success {
                    append_log_text(
                        &widgets_timer.build_log_view,
                        &format!("\n[CONFIGURE SUCCESS] `{}` finished successfully.", cfg_cmd),
                    );
                    update_build_status(
                        &widgets_timer.lbl_build_status,
                        "BUILDING...",
                        StatusKind::Active,
                    );
                    run_build_stage(
                        cmd.clone(),
                        args.clone(),
                        exec_dir.clone(),
                        dir_timer.clone(),
                        build_sys_timer.clone(),
                        build_label_timer.clone(),
                        flash_after_build,
                        &state_timer,
                        &widgets_timer,
                    );
                } else {
                    let code_str = code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "unknown".to_string());
                    append_log_text(
                        &widgets_timer.build_log_view,
                        &format!(
                            "\n[CONFIGURE FAILED] {} exited with error code {}. Build halted.",
                            cfg_cmd, code_str
                        ),
                    );
                    update_build_status(
                        &widgets_timer.lbl_build_status,
                        "CONFIGURE FAILED",
                        StatusKind::Error,
                    );
                    widgets_timer
                        .toast_overlay
                        .add_toast(adw::Toast::new("[ERROR] CMake configure failed (see log)"));
                    finish_build_pipeline_idle(&state_timer, &widgets_timer);
                }
                return glib::ControlFlow::Break;
            }

            glib::ControlFlow::Continue
        });
        return;
    }

    run_build_stage(
        cmd,
        args,
        exec_dir,
        dir,
        build_sys,
        build_label,
        flash_after_build,
        state,
        widgets,
    );
}

/// Format a concise Git context header line printed to the build console before compiling
/// or flashing.
pub fn format_git_console_banner(
    stage: &str,
    git_ctx: Option<&stakhal_core::source::GitContext>,
) -> String {
    match git_ctx {
        Some(ctx) => {
            let dirty_word = if ctx.dirty {
                "YES (uncommitted changes)"
            } else {
                "no"
            };
            let ab = match (ctx.ahead, ctx.behind) {
                (Some(a), Some(b)) if a > 0 || b > 0 => format!(" | Ahead/Behind: +{a}/-{b}"),
                _ => String::new(),
            };
            format!(
                "[GIT {}] Branch: {} | Commit: {} ({}) | Dirty: {}{}",
                stage,
                ctx.branch_or_detached_label(),
                ctx.short_hash,
                ctx.full_hash,
                dirty_word,
                ab
            )
        }
        None => format!(
            "[GIT {}] Repository: none (non-git project directory)",
            stage
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_build_stage(
    cmd: String,
    args: Vec<String>,
    exec_dir: PathBuf,
    dir: PathBuf,
    build_sys: Option<toolchain::builder::BuildSystem>,
    build_label: String,
    flash_after_build: bool,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
) {
    // Snapshot and record the latest Git context for this build so compile & serial banner
    // checks know exact branch, commit, and dirty status.
    let git_ctx_snapshot = {
        let st = state.borrow();
        let proj = st.project.borrow();
        let ctx = proj
            .current_git_context
            .clone()
            .or_else(|| proj.loaded_git_context.clone());
        drop(proj);
        st.build_trace.borrow_mut().last_build_git_context = ctx.clone();
        ctx
    };

    // Generate build-info header before invoking compiler
    let target_override = state.borrow().project.borrow().target_override.clone();
    let target = toolchain::traceability::resolve_target_for_project_with_override(
        &dir,
        target_override.as_deref(),
    );
    match toolchain::traceability::generate_build_info_header_for_target(&dir, &target) {
        Ok(hash) => {
            append_log_text(
                &widgets.build_log_view,
                &format!(
                    "[TRACE] Generated Core/Inc/{} ({}: \"{}\")",
                    target.header_filename, target.hash_macro, hash
                ),
            );
        }
        Err(err) => {
            append_log_text(
                &widgets.build_log_view,
                &format!(
                    "[TRACE WARNING] Failed to generate build info header: {}",
                    err
                ),
            );
        }
    }

    append_log_text(
        &widgets.build_log_view,
        "============================================================",
    );
    append_log_text(
        &widgets.build_log_view,
        &format_git_console_banner("PRE-BUILD", git_ctx_snapshot.as_ref()),
    );
    append_log_text(
        &widgets.build_log_view,
        &format!(
            "[BUILD] [{}] Running `{} {}` in {}",
            build_label,
            cmd,
            args.join(" "),
            exec_dir.display()
        ),
    );
    append_log_text(
        &widgets.build_log_view,
        "============================================================",
    );

    let rx = toolchain::runner::spawn_streaming_process(cmd.clone(), args, exec_dir);

    let state_timer = Rc::clone(state);
    let widgets_timer = Rc::clone(widgets);
    let dir_timer = dir.clone();
    let build_sys_timer = build_sys.clone();

    glib::timeout_add_local(std::time::Duration::from_millis(25), move || {
        let mut finished = None;
        while let Ok(evt) = rx.try_recv() {
            match evt {
                toolchain::runner::ProcessEvent::Line(line) => {
                    append_log_text(&widgets_timer.build_log_view, &line);
                }
                toolchain::runner::ProcessEvent::Finished(success, code) => {
                    finished = Some((success, code));
                }
                toolchain::runner::ProcessEvent::FailedToStart(err) => {
                    append_log_text(&widgets_timer.build_log_view, &format!("[ERROR] {}", err));
                }
                _ => {}
            }
        }

        if let Some((success, code)) = finished {
            if success {
                append_log_text(
                    &widgets_timer.build_log_view,
                    &format!("\n[BUILD SUCCESS] `{}` finished successfully.", cmd),
                );
                let current_plan = state_timer
                    .borrow()
                    .build_trace
                    .borrow()
                    .current_build_plan
                    .clone();
                let res = toolchain::builder::resolve_artifact_for_build_plan(
                    &dir_timer,
                    current_plan.as_ref(),
                    build_sys_timer.as_ref(),
                );
                match res {
                    toolchain::makefile::ArtifactResolution::Exact(bin_path) => {
                        append_log_text(
                            &widgets_timer.build_log_view,
                            &format!("[ARTIFACT] Resolved output binary: {}", bin_path.display()),
                        );
                        if flash_after_build {
                            update_build_status(
                                &widgets_timer.lbl_build_status,
                                "PROBING...",
                                StatusKind::Active,
                            );
                            run_probe_detection_and_flash(
                                bin_path,
                                &state_timer,
                                &widgets_timer,
                                dir_timer.clone(),
                            );
                        } else {
                            update_build_status(
                                &widgets_timer.lbl_build_status,
                                "SUCCESS",
                                StatusKind::Ready,
                            );
                            widgets_timer
                                .toast_overlay
                                .add_toast(adw::Toast::new("[OK] Build succeeded"));
                            let has_build_system = {
                                let st = state_timer.borrow();
                                let mut bt = st.build_trace.borrow_mut();
                                bt.build_in_progress = false;
                                bt.has_build_system
                            };
                            widgets_timer.btn_build.set_sensitive(has_build_system);
                            widgets_timer
                                .btn_build_flash
                                .set_sensitive(has_build_system);
                            update_traceability_ui(&state_timer, &widgets_timer);
                        }
                    }
                    toolchain::makefile::ArtifactResolution::MultipleCandidates(candidates) => {
                        append_log_text(
                            &widgets_timer.build_log_view,
                            &format!(
                                "[ARTIFACT] Found {} candidate .bin files in build directory:",
                                candidates.len()
                            ),
                        );
                        for c in &candidates {
                            append_log_text(
                                &widgets_timer.build_log_view,
                                &format!("  - {}", c.display()),
                            );
                        }
                        if flash_after_build {
                            update_build_status(
                                &widgets_timer.lbl_build_status,
                                "SELECT ARTIFACT",
                                StatusKind::Active,
                            );

                            let mut responses: Vec<(String, gtk4::ResponseType)> = candidates
                                .iter()
                                .enumerate()
                                .filter_map(|(idx, c)| {
                                    u16::try_from(idx).ok().map(|id| {
                                        let name = c
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy()
                                            .into_owned();
                                        (name, gtk4::ResponseType::Other(id))
                                    })
                                })
                                .collect();
                            responses.push(("Cancel".to_string(), gtk4::ResponseType::Cancel));

                            let state_dlg = Rc::clone(&state_timer);
                            let widgets_dlg = Rc::clone(&widgets_timer);
                            let cand_clone = candidates.clone();
                            let dir_clone = dir_timer.clone();
                            present_message_dialog(
                                &widgets_timer.window,
                                "Multiple Build Artifacts Found",
                                "Please select which binary to flash:",
                                None,
                                &responses,
                                None,
                                move |resp| {
                                    if let gtk4::ResponseType::Other(idx) = resp {
                                        if let Some(chosen) = cand_clone.get(idx as usize) {
                                            append_log_text(
                                                &widgets_dlg.build_log_view,
                                                &format!(
                                                    "[ARTIFACT] Selected candidate: {}",
                                                    chosen.display()
                                                ),
                                            );
                                            run_probe_detection_and_flash(
                                                chosen.clone(),
                                                &state_dlg,
                                                &widgets_dlg,
                                                dir_clone.clone(),
                                            );
                                            return;
                                        }
                                    }
                                    append_log_text(
                                        &widgets_dlg.build_log_view,
                                        "[ARTIFACT] Operation cancelled by user.",
                                    );
                                    update_build_status(
                                        &widgets_dlg.lbl_build_status,
                                        "CANCELLED",
                                        StatusKind::Idle,
                                    );
                                    finish_build_pipeline_idle(&state_dlg, &widgets_dlg);
                                },
                            );
                        } else {
                            update_build_status(
                                &widgets_timer.lbl_build_status,
                                "SUCCESS",
                                StatusKind::Ready,
                            );
                            widgets_timer
                                .toast_overlay
                                .add_toast(adw::Toast::new("[OK] Build succeeded"));
                            let has_build_system = {
                                let st = state_timer.borrow();
                                let mut bt = st.build_trace.borrow_mut();
                                bt.build_in_progress = false;
                                bt.has_build_system
                            };
                            widgets_timer.btn_build.set_sensitive(has_build_system);
                            widgets_timer
                                .btn_build_flash
                                .set_sensitive(has_build_system);
                            update_traceability_ui(&state_timer, &widgets_timer);
                        }
                    }
                    toolchain::makefile::ArtifactResolution::ConversionFailed(failures) => {
                        for (elf_path, err) in &failures {
                            append_log_text(
                                &widgets_timer.build_log_view,
                                &format!(
                                    "[ERROR] Failed to convert {} to .bin: {}",
                                    elf_path.display(),
                                    err
                                ),
                            );
                        }
                        widgets_timer.toast_overlay.add_toast(adw::Toast::new(
                            "[ERROR] Failed to convert .elf to .bin (see build log)",
                        ));
                        finish_build_with_error(&state_timer, &widgets_timer, "CONVERSION FAILED");
                    }
                    toolchain::makefile::ArtifactResolution::NoneFound(expected) => {
                        append_log_text(&widgets_timer.build_log_view, &format!("[ERROR] Build succeeded but target .bin was not found. Expected: {}", expected.display()));
                        finish_build_with_error(&state_timer, &widgets_timer, "ARTIFACT MISSING");
                    }
                }
            } else {
                let code_str = code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                let action_type = if flash_after_build {
                    "Flashing halted."
                } else {
                    "Build failed."
                };
                append_log_text(
                    &widgets_timer.build_log_view,
                    &format!(
                        "\n[BUILD FAILED] {} exited with error code {}. {}",
                        cmd, code_str, action_type
                    ),
                );
                finish_build_with_error(&state_timer, &widgets_timer, "BUILD FAILED");
            }

            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    });
}

fn finish_build_with_error(
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
    status_label: &str,
) {
    update_build_status(&widgets.lbl_build_status, status_label, StatusKind::Error);
    let has_build_system = {
        let st = state.borrow();
        let mut bt = st.build_trace.borrow_mut();
        bt.build_in_progress = false;
        bt.has_build_system
    };
    widgets.btn_build.set_sensitive(has_build_system);
    widgets.btn_build_flash.set_sensitive(has_build_system);
    update_traceability_ui(state, widgets);
}

fn apply_traceability_status_to_label(
    label: &gtk4::Label,
    status: &toolchain::traceability::TraceabilityStatus,
) {
    label.remove_css_class("status-ready");
    label.remove_css_class("status-active");
    label.remove_css_class("status-error");
    label.remove_css_class("status-idle");
    label.remove_css_class("dim-label");

    match status {
        toolchain::traceability::TraceabilityStatus::Unknown => {
            label.set_text("BUILD: Unknown");
            label.add_css_class("dim-label");
            label.set_tooltip_text(Some(
                "Firmware build unknown (not flashed with traceability enabled, or haven't reconnected since)",
            ));
        }
        toolchain::traceability::TraceabilityStatus::Dirty { base_hash } => {
            label.set_text(&format!("BUILD: {}-dirty", base_hash));
            label.add_css_class("status-active");
            label.set_tooltip_text(Some(&format!(
                "Board was flashed from an uncommitted working tree near {} - exact source unknown",
                base_hash
            )));
        }
        toolchain::traceability::TraceabilityStatus::MatchesWorkingTree { hash } => {
            label.set_text(&format!("BUILD: {} (Matches working tree)", hash));
            label.add_css_class("status-ready");
            label.set_tooltip_text(Some("Board matches working tree"));
        }
        toolchain::traceability::TraceabilityStatus::BehindWorkingTree { hash, count } => {
            let commit_str = if *count == 1 {
                "1 commit".to_string()
            } else {
                format!("{} commits", count)
            };
            label.set_text(&format!("BUILD: {} ({} behind)", hash, commit_str));
            label.add_css_class("status-active");
            label.set_tooltip_text(Some(&format!(
                "Board is {} behind working tree",
                commit_str
            )));
        }
        toolchain::traceability::TraceabilityStatus::Diverged { hash } => {
            label.set_text(&format!("BUILD: {} (Diverged)", hash));
            label.add_css_class("status-error");
            label.set_tooltip_text(Some("Board's build doesn't match this branch's history"));
        }
    }
}

fn apply_serial_git_match_label(
    label: &gtk4::Label,
    status: &toolchain::traceability::SerialGitMatchStatus,
) {
    for cls in ["status-ready", "status-active", "status-error", "dim-label"] {
        label.remove_css_class(cls);
    }

    match status {
        toolchain::traceability::SerialGitMatchStatus::NoBannerYet => {
            label.set_text("SERIAL BUILD: Waiting for boot banner (STAKHAL_BUILD: / AA_BUILD:)");
            label.add_css_class("dim-label");
        }
        toolchain::traceability::SerialGitMatchStatus::UnknownBuild => {
            label.set_text("SERIAL BUILD: Firmware hash received (no local Git context to verify)");
            label.add_css_class("dim-label");
        }
        toolchain::traceability::SerialGitMatchStatus::MatchesBuild { summary, is_dirty } => {
            if *is_dirty {
                label.set_text(&format!(
                    "SERIAL BUILD: Running firmware matches loaded branch ({}) [dirty build]",
                    summary
                ));
                label.add_css_class("status-active");
            } else {
                label.set_text(&format!(
                    "SERIAL BUILD: Running firmware matches loaded branch ({})",
                    summary
                ));
                label.add_css_class("status-ready");
            }
        }
        toolchain::traceability::SerialGitMatchStatus::Mismatch { running, expected } => {
            label.set_text(&format!(
                "SERIAL BUILD: Board is running a different build ({}) — expected {}",
                running, expected
            ));
            label.add_css_class("status-error");
        }
    }
}

pub fn update_traceability_ui(state: &Rc<RefCell<AppState>>, widgets: &Rc<AppWidgets>) {
    let (
        project_dir,
        main_c_path,
        target_override,
        build_in_progress,
        captured_hash,
        captured_banner,
        last_build_git,
        loaded_git,
    ) = {
        let st = state.borrow();
        let proj = st.project.borrow();
        let bt = st.build_trace.borrow();
        (
            proj.project_dir.clone(),
            proj.discovered_main_c.clone(),
            proj.target_override.clone(),
            bt.build_in_progress,
            bt.captured_build_hash.clone(),
            bt.captured_build_banner.clone(),
            bt.last_build_git_context.clone(),
            proj.loaded_git_context
                .clone()
                .or_else(|| proj.current_git_context.clone()),
        )
    };

    let banner_match = toolchain::traceability::compare_serial_banner_to_git(
        captured_banner.as_ref(),
        last_build_git.as_ref(),
        loaded_git.as_ref(),
    );
    apply_serial_git_match_label(&widgets.lbl_serial_git_match, &banner_match);

    let status = match (&project_dir, &captured_hash) {
        (Some(dir), Some(hash)) => toolchain::traceability::compare_build_hash_to_head(dir, hash),
        _ => toolchain::traceability::TraceabilityStatus::Unknown,
    };
    apply_traceability_status_to_label(&widgets.lbl_build_traceability, &status);

    let is_matched = matches!(
        status,
        toolchain::traceability::TraceabilityStatus::MatchesWorkingTree { .. }
    );
    {
        let st = state.borrow();
        let mut bt = st.build_trace.borrow_mut();
        if is_matched {
            if !bt.traceability_was_matched {
                bt.traceability_was_matched = true;
                bt.traceability_verify_start = Some(std::time::Instant::now());
                widgets.area_traceability_verify.queue_draw();
            }
        } else if bt.traceability_was_matched {
            bt.traceability_was_matched = false;
            bt.traceability_verify_start = None;
            widgets.area_traceability_verify.queue_draw();
        }
    }

    match (project_dir, main_c_path) {
        (Some(dir), Some(main_c)) => {
            let is_git = toolchain::traceability::is_git_repository(&dir);
            let target = toolchain::traceability::resolve_target_for_project_with_override(
                &dir,
                target_override.as_deref(),
            );
            let is_enabled = toolchain::traceability::is_traceability_enabled_in_source_for_target(
                &main_c, &target,
            );

            state
                .borrow()
                .build_trace
                .borrow_mut()
                .is_traceability_enabled = is_enabled;

            if !is_git {
                widgets.btn_enable_traceability.set_sensitive(false);
                widgets
                    .btn_enable_traceability
                    .set_tooltip_text(Some("Build traceability requires a Git repository"));
            } else if is_enabled {
                widgets.btn_enable_traceability.set_sensitive(false);
                widgets
                    .btn_enable_traceability
                    .set_tooltip_text(Some("Build traceability already enabled in main.c"));
            } else if build_in_progress {
                widgets.btn_enable_traceability.set_sensitive(false);
                widgets
                    .btn_enable_traceability
                    .set_tooltip_text(Some("Build in progress..."));
            } else {
                widgets.btn_enable_traceability.set_sensitive(true);
                widgets.btn_enable_traceability.set_tooltip_text(Some(
                    "Enable build traceability by inserting version banner into main.c",
                ));
            }
        }
        _ => {
            widgets.btn_enable_traceability.set_sensitive(false);
            widgets
                .btn_enable_traceability
                .set_tooltip_text(Some("Load a project to enable build traceability"));
        }
    }
}

fn resolve_ui_flash_command(
    artifact: &std::path::Path,
    probe_serial: Option<&str>,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
    project_dir: &std::path::Path,
) -> Option<stakhal_core::adapter::CommandSpec> {
    let (adapter_opt, manifest_opt) = {
        let st = state.borrow();
        let proj = st.project.borrow();
        let adapter_opt = proj
            .selected_adapter_id
            .as_deref()
            .and_then(|id| proj.adapter_registry.get(id));
        (adapter_opt, proj.project_manifest.clone())
    };
    let plan = match toolchain::flasher::build_flash_plan(
        adapter_opt.as_deref(),
        manifest_opt.as_ref(),
        project_dir,
        probe_serial,
        artifact,
    ) {
        Ok(plan) => plan,
        Err(err) => {
            append_log_text(&widgets.build_log_view, &format!("[FLASH ERROR] {err}"));
            update_build_status(&widgets.lbl_build_status, "FLASH ERROR", StatusKind::Error);
            widgets.toast_overlay.add_toast(adw::Toast::new(&err));
            finish_build_pipeline_idle(state, widgets);
            return None;
        }
    };
    let cmd_spec = if plan.has_gpio_steps() {
        None
    } else {
        plan.steps.iter().find_map(|s| match s {
            stakhal_core::adapter::Step::Command(spec) => Some(spec.clone()),
            _ => None,
        })
    };

    if let Some(spec) = cmd_spec {
        Some(spec)
    } else {
        let msg = "This flash method requires the headless agent (plan contains GPIO/serial steps not executed by the desktop UI).";
        append_log_text(&widgets.build_log_view, &format!("[FLASH] {msg}"));
        update_build_status(
            &widgets.lbl_build_status,
            "HEADLESS ONLY",
            StatusKind::Error,
        );
        widgets.toast_overlay.add_toast(adw::Toast::new(msg));
        finish_build_pipeline_idle(state, widgets);
        None
    }
}

pub fn run_probe_detection_and_flash(
    artifact: PathBuf,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
    project_dir: PathBuf,
) {
    if resolve_ui_flash_command(&artifact, None, state, widgets, &project_dir).is_none() {
        return;
    }

    append_log_text(
        &widgets.build_log_view,
        "\n============================================================",
    );
    append_log_text(
        &widgets.build_log_view,
        "[PROBE] Scanning for connected ST-Link programmers (`st-info --probe`)...",
    );
    append_log_text(
        &widgets.build_log_view,
        "============================================================",
    );

    match toolchain::probe::detect_stlink_probes() {
        Ok(probes) => {
            if probes.len() == 1 {
                let p = &probes[0];
                append_log_text(
                    &widgets.build_log_view,
                    &format!("[PROBE] Detected single target: {}", p.display_label()),
                );
                run_flash_stage(
                    artifact,
                    Some(p.serial.clone()),
                    state,
                    widgets,
                    project_dir,
                );
            } else {
                append_log_text(
                    &widgets.build_log_view,
                    &format!("[PROBE] Detected {} ST-Link programmers:", probes.len()),
                );
                for p in &probes {
                    append_log_text(
                        &widgets.build_log_view,
                        &format!("  - {}", p.display_label()),
                    );
                }
                update_build_status(
                    &widgets.lbl_build_status,
                    "SELECT PROBE",
                    StatusKind::Active,
                );

                let mut responses: Vec<(String, gtk4::ResponseType)> = probes
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, p)| {
                        u16::try_from(idx)
                            .ok()
                            .map(|id| (p.display_label(), gtk4::ResponseType::Other(id)))
                    })
                    .collect();
                responses.push(("Cancel".to_string(), gtk4::ResponseType::Cancel));

                let state_dlg = Rc::clone(state);
                let widgets_dlg = Rc::clone(widgets);
                let probes_clone = probes.clone();
                let artifact_clone = artifact.clone();
                let dir_clone = project_dir.clone();

                present_message_dialog(
                    &widgets.window,
                    "Multiple ST-Link Probes Detected",
                    "Please select which ST-Link probe to flash:",
                    None,
                    &responses,
                    None,
                    move |resp| {
                        if let gtk4::ResponseType::Other(idx) = resp {
                            if let Some(chosen) = probes_clone.get(idx as usize) {
                                append_log_text(
                                    &widgets_dlg.build_log_view,
                                    &format!("[PROBE] Selected target: {}", chosen.display_label()),
                                );
                                run_flash_stage(
                                    artifact_clone.clone(),
                                    Some(chosen.serial.clone()),
                                    &state_dlg,
                                    &widgets_dlg,
                                    dir_clone.clone(),
                                );
                                return;
                            }
                        }
                        append_log_text(
                            &widgets_dlg.build_log_view,
                            "[PROBE] Flashing cancelled by user.",
                        );
                        update_build_status(
                            &widgets_dlg.lbl_build_status,
                            "CANCELLED",
                            StatusKind::Idle,
                        );
                        finish_build_pipeline_idle(&state_dlg, &widgets_dlg);
                    },
                );
            }
        }
        Err(err) => {
            append_log_text(&widgets.build_log_view, &format!("[ERROR] {}", err));
            let (txt, kind) = match err {
                toolchain::probe::ProbeError::ToolNotFound => {
                    ("ST-INFO MISSING", StatusKind::Error)
                }
                toolchain::probe::ProbeError::ZeroProbesFound => ("NO PROBE", StatusKind::Active),
                toolchain::probe::ProbeError::ExecutionFailed(_) => {
                    ("PROBE ERROR", StatusKind::Error)
                }
            };
            update_build_status(&widgets.lbl_build_status, txt, kind);
            widgets
                .toast_overlay
                .add_toast(adw::Toast::new(&format!("[ERROR] {}", err)));
            let has_build_system = {
                let st = state.borrow();
                let mut bt = st.build_trace.borrow_mut();
                bt.build_in_progress = false;
                bt.has_build_system
            };
            widgets.btn_build.set_sensitive(has_build_system);
            widgets.btn_build_flash.set_sensitive(has_build_system);
            update_traceability_ui(state, widgets);
        }
    }
}

pub fn run_flash_stage(
    artifact: PathBuf,
    probe_serial: Option<String>,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
    project_dir: PathBuf,
) {
    let Some(cmd_spec) = resolve_ui_flash_command(
        &artifact,
        probe_serial.as_deref(),
        state,
        widgets,
        &project_dir,
    ) else {
        return;
    };

    if !toolchain::runner::is_executable_on_path(&cmd_spec.program) {
        append_log_text(
            &widgets.build_log_view,
            &format!(
                "[ERROR] `{}` executable not found on PATH. Please install stlink-tools (e.g. `sudo apt install stlink-tools`).",
                cmd_spec.program
            ),
        );
        update_build_status(
            &widgets.lbl_build_status,
            "ST-FLASH MISSING",
            StatusKind::Error,
        );
        widgets.toast_overlay.add_toast(adw::Toast::new(&format!(
            "[ERROR] `{}` not found on PATH",
            cmd_spec.program
        )));
        let has_build_system = {
            let st = state.borrow();
            let mut bt = st.build_trace.borrow_mut();
            bt.build_in_progress = false;
            bt.has_build_system
        };
        widgets.btn_build.set_sensitive(has_build_system);
        widgets.btn_build_flash.set_sensitive(has_build_system);
        update_traceability_ui(state, widgets);
        return;
    }

    crate::ui::setup_serial::stop_and_reset_hil_runner(state, widgets);

    // Phase 5: Disconnect any active serial session prior to flashing to avoid USB port contention
    let was_serial_connected = state.borrow().serial.borrow().is_serial_connected;
    if was_serial_connected {
        let session = {
            let st = state.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.intentional_disconnect = true;
            ser.is_serial_connected = false;
            ser.serial_session.take()
        };
        if let Some(session) = session {
            session
                .tx_cmd
                .send(crate::toolchain::serial::SerialTxCommand::Disconnect)
                .ok();
        }
        widgets.btn_connect_serial.set_label("Connect");
        widgets
            .btn_connect_serial
            .remove_css_class("destructive-action");
        widgets.btn_connect_serial.add_css_class("suggested-action");
        update_build_status(&widgets.lbl_serial_status, "DISCONNECTED", StatusKind::Idle);
        widgets.combo_port.set_sensitive(true);
        widgets.combo_baud.set_sensitive(true);
        widgets.btn_refresh_ports.set_sensitive(true);
    }

    let (cmd, args, cmd_cwd) = (cmd_spec.program, cmd_spec.args, cmd_spec.cwd);
    let git_ctx_for_flash = {
        let st = state.borrow();
        let bt_ctx = st.build_trace.borrow().last_build_git_context.clone();
        bt_ctx.or_else(|| {
            let proj = st.project.borrow();
            proj.current_git_context
                .clone()
                .or_else(|| proj.loaded_git_context.clone())
        })
    };

    update_build_status(&widgets.lbl_build_status, "FLASHING...", StatusKind::Active);
    append_log_text(
        &widgets.build_log_view,
        "\n============================================================",
    );
    append_log_text(
        &widgets.build_log_view,
        &format_git_console_banner("PRE-FLASH", git_ctx_for_flash.as_ref()),
    );
    append_log_text(
        &widgets.build_log_view,
        &format!("[FLASH] Running `{} {}`", cmd, args.join(" ")),
    );
    append_log_text(
        &widgets.build_log_view,
        "============================================================",
    );

    let rx = toolchain::runner::spawn_streaming_process(cmd, args, cmd_cwd);

    let state_timer = Rc::clone(state);
    let widgets_timer = Rc::clone(widgets);

    glib::timeout_add_local(std::time::Duration::from_millis(25), move || {
        let mut finished = None;
        while let Ok(evt) = rx.try_recv() {
            match evt {
                toolchain::runner::ProcessEvent::Line(line) => {
                    append_log_text(&widgets_timer.build_log_view, &line);
                }
                toolchain::runner::ProcessEvent::Finished(success, code) => {
                    finished = Some((success, code));
                }
                toolchain::runner::ProcessEvent::FailedToStart(err) => {
                    append_log_text(&widgets_timer.build_log_view, &format!("[ERROR] {}", err));
                }
                _ => {}
            }
        }

        if let Some((success, code)) = finished {
            let has_build_system = {
                let st = state_timer.borrow();
                let mut bt = st.build_trace.borrow_mut();
                bt.build_in_progress = false;
                bt.has_build_system
            };
            widgets_timer.btn_build.set_sensitive(has_build_system);
            widgets_timer
                .btn_build_flash
                .set_sensitive(has_build_system);
            update_traceability_ui(&state_timer, &widgets_timer);

            if success {
                append_log_text(&widgets_timer.build_log_view, "\n[FLASH SUCCESS] Firmware written to 0x08000000 and target MCU reset successfully!");
                update_build_status(
                    &widgets_timer.lbl_build_status,
                    "SUCCESS",
                    StatusKind::Ready,
                );
                {
                    let st = state_timer.borrow();
                    let mut bt = st.build_trace.borrow_mut();
                    bt.flash_verify_start = Some(std::time::Instant::now());
                }
                widgets_timer.area_flash_verify.queue_draw();
                widgets_timer
                    .toast_overlay
                    .add_toast(adw::Toast::new("[OK] Build and Flash Succeeded!"));

                // Phase 5: Auto-switch to Serial Monitor tab and auto-reconnect
                crate::navigate_stack(
                    &widgets_timer.stack,
                    "serial_monitor",
                    gtk4::StackTransitionType::SlideLeft,
                );
                crate::auto_reconnect_serial_after_flash(&state_timer, &widgets_timer);
            } else {
                {
                    let st = state_timer.borrow();
                    let mut bt = st.build_trace.borrow_mut();
                    bt.flash_verify_start = None;
                }
                widgets_timer.area_flash_verify.queue_draw();
                let code_str = code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                append_log_text(
                    &widgets_timer.build_log_view,
                    &format!("\n[FLASH FAILED] st-flash exited with code {}.", code_str),
                );
                update_build_status(
                    &widgets_timer.lbl_build_status,
                    "FLASH FAILED",
                    StatusKind::Error,
                );
                widgets_timer
                    .toast_overlay
                    .add_toast(adw::Toast::new("[ERROR] Flash failed (see console output)"));
            }

            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_git_console_banner() {
        let non_git = format_git_console_banner("PRE-BUILD", None);
        assert!(non_git.contains("[GIT PRE-BUILD]"));
        assert!(non_git.contains("non-git"));

        let ctx = stakhal_core::source::GitContext {
            repo_root: PathBuf::from("/tmp/repo"),
            branch: Some("feat/serial-link".to_string()),
            detached: false,
            short_hash: "a1b2c3d".to_string(),
            full_hash: "a1b2c3d4e5f60000".to_string(),
            dirty: true,
            ahead: Some(1),
            behind: Some(0),
        };
        let dirty_line = format_git_console_banner("PRE-FLASH", Some(&ctx));
        assert!(dirty_line.contains("[GIT PRE-FLASH]"));
        assert!(dirty_line.contains("Branch: feat/serial-link"));
        assert!(dirty_line.contains("Commit: a1b2c3d (a1b2c3d4e5f60000)"));
        assert!(dirty_line.contains("Dirty: YES"));
        assert!(dirty_line.contains("+1/-0"));
    }

    #[test]
    fn test_format_flash_confirmation_message() {
        assert_eq!(format_flash_confirmation_message(None), None);

        let mut ctx = stakhal_core::source::GitContext {
            repo_root: PathBuf::from("/tmp/repo"),
            branch: Some("main".to_string()),
            detached: false,
            short_hash: "1234567".to_string(),
            full_hash: "1234567890abcdef".to_string(),
            dirty: false,
            ahead: None,
            behind: None,
        };
        assert_eq!(format_flash_confirmation_message(Some(&ctx)), None);

        ctx.dirty = true;
        let (h_dirty, b_dirty) = format_flash_confirmation_message(Some(&ctx)).unwrap();
        assert!(h_dirty.contains("Uncommitted Changes"));
        assert!(b_dirty.contains("main"));
        assert!(b_dirty.contains("1234567"));

        ctx.detached = true;
        ctx.branch = None;
        let (h_both, b_both) = format_flash_confirmation_message(Some(&ctx)).unwrap();
        assert!(h_both.contains("Detached HEAD"));
        assert!(b_both.contains("DETACHED HEAD"));
        assert!(b_both.contains("uncommitted changes"));
    }
}
