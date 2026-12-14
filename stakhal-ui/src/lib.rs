use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;
pub mod cli;
pub mod config;
pub mod easter_egg;
pub mod state;
pub mod toolchain;
pub mod ui;
use crate::ui::serial_monitor::{build_serial_monitor_panel, SerialMonitorWidgets};
pub use ui::setup_build_flash::{execute_build_pipeline, update_traceability_ui};
pub use ui::setup_project::{do_load_project, try_discover_folder};
pub use ui::setup_serial::{
    auto_reconnect_serial_after_flash, refresh_serial_ports, send_serial_command,
    update_quick_send_buttons,
};

pub(crate) fn append_log_text(view: &gtk4::TextView, text: &str) {
    let buffer = view.buffer();
    let mut end_iter = buffer.end_iter();
    buffer.insert(&mut end_iter, text);
    if !text.ends_with('\n') {
        buffer.insert(&mut buffer.end_iter(), "\n");
    }
    let mark = buffer.create_mark(None, &buffer.end_iter(), false);
    view.scroll_to_mark(&mark, 0.0, true, 0.0, 1.0);
}

pub const MAX_SERIAL_LOG_LINES: i32 = 5_000;

/// Trim oldest lines from the top of `buffer` so its total line count never exceeds `max_lines`.
pub fn trim_text_buffer_lines(buffer: &gtk4::TextBuffer, max_lines: i32) {
    if max_lines < 1 {
        return;
    }
    let line_count = buffer.line_count();
    if line_count > max_lines {
        let trim_to_line = line_count - max_lines;
        let mut start = buffer.start_iter();
        if let Some(mut cut) = buffer.iter_at_line(trim_to_line) {
            buffer.delete(&mut start, &mut cut);
        }
    }
}

/// Append `text` to a serial console `TextView`, enforcing an upper line cap `max_lines`.
pub fn append_serial_text_with_cap(
    view: &gtk4::TextView,
    scrolled: &gtk4::ScrolledWindow,
    text: &str,
    max_lines: i32,
) {
    let vadj = scrolled.vadjustment();
    let is_at_bottom = (vadj.value() + vadj.page_size()) >= (vadj.upper() - 25.0);

    let buffer = view.buffer();
    let mut end_iter = buffer.end_iter();
    buffer.insert(&mut end_iter, text);
    trim_text_buffer_lines(&buffer, max_lines);

    if is_at_bottom {
        let mark = buffer.create_mark(None, &buffer.end_iter(), false);
        view.scroll_to_mark(&mark, 0.0, true, 0.0, 1.0);
    }
}

pub fn append_serial_text(view: &gtk4::TextView, scrolled: &gtk4::ScrolledWindow, text: &str) {
    append_serial_text_with_cap(view, scrolled, text, MAX_SERIAL_LOG_LINES);
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub enum StatusKind {
    Ready,
    Active,
    Error,
    Idle,
}

pub fn update_build_status(lbl: &gtk4::Label, text: &str, kind: StatusKind) {
    lbl.set_text(text);
    lbl.remove_css_class("status-ready");
    lbl.remove_css_class("status-active");
    lbl.remove_css_class("status-error");
    lbl.remove_css_class("status-idle");
    match kind {
        StatusKind::Ready => lbl.add_css_class("status-ready"),
        StatusKind::Active => lbl.add_css_class("status-active"),
        StatusKind::Error => lbl.add_css_class("status-error"),
        StatusKind::Idle => lbl.add_css_class("status-idle"),
    }
}

pub fn navigate_stack(
    stack: &gtk4::Stack,
    child_name: &str,
    transition: gtk4::StackTransitionType,
) {
    let duration =
        ui::tokens::motion::effective_duration_ms(ui::tokens::motion::DURATION_SHORT_MS) as u32;
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(duration);

    // Reset margins on all children to avoid any residual layout offset
    let mut c_opt = stack.first_child();
    while let Some(c) = c_opt {
        c.set_margin_start(0);
        c.set_margin_end(0);
        c_opt = c.next_sibling();
    }

    if duration == 0 {
        stack.set_visible_child_name(child_name);
        return;
    }

    let is_forward = !matches!(
        transition,
        gtk4::StackTransitionType::SlideRight
            | gtk4::StackTransitionType::OverRight
            | gtk4::StackTransitionType::UnderRight
    );

    if let Some(child) = stack.child_by_name(child_name) {
        let initial_offset = 10;
        if is_forward {
            child.set_margin_start(initial_offset);
            child.set_margin_end(0);
        } else {
            child.set_margin_end(initial_offset);
            child.set_margin_start(0);
        }

        let start_time = std::time::Instant::now();
        let total_duration =
            std::time::Duration::from_millis(ui::tokens::motion::DURATION_SHORT_MS);

        child.add_tick_callback(move |widget, _| {
            let elapsed = start_time.elapsed();
            if elapsed >= total_duration || !ui::tokens::motion::is_animations_enabled() {
                widget.set_margin_start(0);
                widget.set_margin_end(0);
                widget.queue_draw();
                return glib::ControlFlow::Break;
            }

            let t = (elapsed.as_secs_f64() / total_duration.as_secs_f64()).clamp(0.0, 1.0);
            let progress = ui::tokens::motion::ease_out_cubic(t);
            let remaining = ((1.0 - progress) * initial_offset as f64).round() as i32;

            if remaining <= 0 || t >= 1.0 {
                widget.set_margin_start(0);
                widget.set_margin_end(0);
                widget.queue_draw();
                return glib::ControlFlow::Break;
            }

            if is_forward {
                widget.set_margin_start(remaining);
                widget.set_margin_end(0);
            } else {
                widget.set_margin_end(remaining);
                widget.set_margin_start(0);
            }

            widget.queue_draw();
            glib::ControlFlow::Continue
        });
    }

    stack.set_visible_child_full(child_name, gtk4::StackTransitionType::Crossfade);
    ui::skin_overlay::trigger_stack_header_flash(stack);
}

use state::{AppState, AppWidgets};
use ui::nucleo_pinout::{build_nucleo_pinout_panel, NucleoPinoutPanelWidgets};
use ui::state_diagram::{build_state_diagram_panel, StateDiagramPanelWidgets};

use ui::main_panel::{build_main_panel, MainPanelWidgets};

pub const APP_ID: &str = "com.stakhal.ui";

pub fn run() {
    run_with_target(None);
}

pub fn run_with_target(target_override: Option<String>) {
    // Default to OpenGL renderer for robust, lag-free hardware acceleration on WSLg & Wayland
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "gl");
    }

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(move |app| {
        build_ui_with_target(app, target_override.clone());
    });
    app.run_with_args(&["stakhal-ui"]);
}

const STAGE_DISABLED_OPACITY_PCT: u32 = 75;

pub fn build_css(p: &ui::tokens::Palette) -> String {
    build_css_for(p, gtk4::minor_version())
}

pub fn build_css_for(p: &ui::tokens::Palette, gtk_minor: u32) -> String {
    let bg_raised = if *p == ui::tokens::Palette::DEFAULT {
        "#1a2026"
    } else {
        p.bg_raised.hex()
    };
    let accent_hover = if *p == ui::tokens::Palette::DEFAULT {
        "#5fe3d7"
    } else {
        p.accent_hover.hex()
    };
    let accent_pressed = if *p == ui::tokens::Palette::DEFAULT {
        "#3bb3a8"
    } else {
        p.accent_pressed.hex()
    };

    let bg_void = p.bg_void.hex();
    let bg_panel = p.bg_panel.hex();
    let border_hair = p.border_hair.hex();
    let text_primary = p.text_primary.hex();
    let text_muted = p.text_muted.hex();
    let state_ready = p.state_ready.hex();
    let state_active = p.state_active.hex();
    let state_error = p.state_error.hex();
    let accent = p.accent.hex();
    let text_strong = p.text_strong.hex();

    let mut css = format!(
        r#"
@define-color bg_void {bg_void};
@define-color bg_panel {bg_panel};
@define-color border_hair {border_hair};
@define-color text_primary {text_primary};
@define-color text_muted {text_muted};
@define-color state_ready {state_ready};
@define-color state_active {state_active};
@define-color state_error {state_error};
@define-color accent {accent};

* {{
    font-family: 'IBM Plex Sans', -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif;
    font-size: 13px;
    border-radius: 0px;
    box-shadow: none;
}}

window, dialog {{
    background-color: @bg_void;
    color: @text_primary;
}}

windowcontrols button {{
    border: none;
    background: transparent;
    border-radius: 0px;
}}

windowcontrols button:hover {{
    border: none;
    background: transparent;
}}

/* Panel and Card Containers */
.card, frame, scrolledwindow.card, box.card {{
    background-color: @bg_panel;
    border: 1px solid @border_hair;
    border-radius: 0px;
}}

/* Buttons */
button.stakhal-btn {{
    font-family: 'IBM Plex Sans', sans-serif;
    font-weight: 500;
    border: 1px solid @border_hair;
    background-color: @bg_panel;
    color: @text_primary;
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    border-radius: 2px;
}}

button.stakhal-btn:hover {{
    border-color: @accent;
    background-color: {bg_raised};
    color: {text_strong};
}}

button.stakhal-btn:active {{
    background-color: {border_hair};
}}

button.stakhal-btn.suggested-action {{
    border: 1px solid @accent;
    background-color: @accent;
    color: @bg_void;
    font-weight: 600;
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    border-radius: 2px;
}}

button.stakhal-btn.suggested-action:hover {{
    border-color: {accent_hover};
    background-color: {accent_hover};
    color: @bg_void;
}}

button.stakhal-btn.suggested-action:active {{
    background-color: {accent_pressed};
}}

button.stakhal-btn.flat {{
    border: 1px solid transparent;
    background-color: transparent;
    color: @text_muted;
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    border-radius: 2px;
}}

button.stakhal-btn.flat:hover {{
    border-color: @border_hair;
    background-color: @bg_panel;
    color: @text_primary;
}}

button.stakhal-btn.flat:active {{
    background-color: {bg_raised};
}}

/* Rows and ListBoxes */
row, listboxrow, actionrow {{
    border-radius: 0px;
    transition: none;
    border-bottom: 1px solid @border_hair;
}}

.stagger-reveal-row {{
    transition: opacity 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.clickable-row {{
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.clickable-row:hover {{
    background-color: {bg_raised};
}}

.clickable-row:active {{
    background-color: {border_hair};
}}

/* Data / Monospace Typography Split */
textview, textview text, .data-mono, .data-mono * {{
    font-family: 'JetBrains Mono', 'DejaVu Sans Mono', 'Liberation Mono', monospace;
    font-size: 12px;
}}

textview text {{
    background-color: @bg_panel;
    color: @text_primary;
}}

.dim-label {{
    color: @text_muted;
}}

.title-1, .title-2, .title-3, .title-4, .heading {{
    font-family: 'IBM Plex Sans', sans-serif;
    color: @text_primary;
    font-weight: 600;
}}

/* Status Chips and Badges */
label.card, .status-chip {{
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    padding: 2px 8px;
}}

/* Strictly Reserved Status Classes (signal only, never decoration) */
.status-ready, .status-ok {{
    color: @state_ready;
    font-weight: 600;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.status-active, .status-busy, .status-warning {{
    color: @state_active;
    font-weight: 600;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.status-error, .status-fault {{
    color: @state_error;
    font-weight: 600;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.status-idle {{
    color: @text_muted;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.implicit-badge {{
    font-family: 'JetBrains Mono', monospace;
    color: @text_muted;
    background-color: {bg_raised};
    border: 1px solid @border_hair;
    border-radius: 2px;
    padding: 2px 6px;
}}

dropdown button {{
    border: 1px solid @border_hair;
    background-color: @bg_panel;
    color: @text_primary;
    border-radius: 2px;
    font-family: 'IBM Plex Sans', sans-serif;
}}
"#
    );

    if *p == ui::tokens::Palette::STAGE {
        let header = p.header.hex();
        let header_fg = p.header_fg.hex();
        let gold = p.gold.hex();
        let gold_light = p.gold_light.hex();
        let gold_deep = p.gold_deep.hex();
        let sky = p.sky.hex();
        let azure = p.azure.hex();
        let root_vars_block = if gtk_minor >= 16 {
            format!(
                r#"
:root {{
    --window-bg-color: @window_bg_color;
    --window-fg-color: @window_fg_color;
    --view-bg-color: @view_bg_color;
    --view-fg-color: @view_fg_color;
    --headerbar-bg-color: @headerbar_bg_color;
    --headerbar-fg-color: @headerbar_fg_color;
    --headerbar-border-color: @headerbar_border_color;
    --headerbar-backdrop-color: @headerbar_backdrop_color;
    --headerbar-shade-color: alpha(@gold, 0.25);
    --card-bg-color: @card_bg_color;
    --card-fg-color: @card_fg_color;
    --dialog-bg-color: @dialog_bg_color;
    --dialog-fg-color: @dialog_fg_color;
    --popover-bg-color: @popover_bg_color;
    --popover-fg-color: @popover_fg_color;
    --accent-bg-color: @accent_bg_color;
    --accent-fg-color: @accent_fg_color;
    --accent-color: @accent_color;
    --dim-opacity: 100%;
    --disabled-opacity: {STAGE_DISABLED_OPACITY_PCT}%;
}}
"#
            )
        } else {
            String::new()
        };
        let disabled_filter_rule = if gtk_minor >= 16 {
            "filter: Opacity(var(--disabled-opacity));".to_string()
        } else {
            format!(
                "filter: opacity({:.2});",
                f64::from(STAGE_DISABLED_OPACITY_PCT) / 100.0
            )
        };
        css.push_str(&format!(
            r#"
@define-color bg_raised {bg_raised};
@define-color header {header};
@define-color header_fg {header_fg};
@define-color gold {gold};
@define-color gold_light {gold_light};
@define-color gold_deep {gold_deep};
@define-color sky {sky};
@define-color azure {azure};

@keyframes stage-shine-sweep {{
    0% {{
        background-position: 120% 0%;
    }}
    100% {{
        background-position: -20% 0%;
    }}
}}

@keyframes stage-active-breath {{
    0% {{
        box-shadow: 0 0 0 0 alpha(@gold_deep, 0);
    }}
    100% {{
        box-shadow: 0 0 0 3px alpha(@gold_deep, 0.35);
    }}
}}

@define-color window_bg_color @bg_void;
@define-color window_fg_color @text_primary;
@define-color view_bg_color @bg_panel;
@define-color view_fg_color @text_primary;
@define-color headerbar_bg_color @header;
@define-color headerbar_fg_color @header_fg;
@define-color headerbar_border_color @gold;
@define-color headerbar_backdrop_color @header;
@define-color card_bg_color @bg_panel;
@define-color card_fg_color @text_primary;
@define-color dialog_bg_color @bg_panel;
@define-color dialog_fg_color @text_primary;
@define-color popover_bg_color @bg_panel;
@define-color popover_fg_color @text_primary;
@define-color accent_bg_color @accent;
@define-color accent_fg_color @bg_void;
@define-color accent_color @accent;
{root_vars_block}
window, dialog {{
    background-color: @bg_void;
    background-image: linear-gradient(180deg, @bg_panel 0%, mix(@bg_void, @azure, 0.28) 100%);
    color: @text_primary;
}}

.title-3,
.title-4 {{
    background-image: linear-gradient(90deg, alpha(@sky, 0.65), alpha(@sky, 0));
    box-shadow: inset 3px 0 0 @gold;
    padding: 4px 10px 4px 13px;
    border-radius: 4px;
    color: @text_primary;
}}

.card,
box.card,
list.boxed-list,
frame,
scrolledwindow.card {{
    background-color: @bg_panel;
    border: 1px solid @sky;
    box-shadow: inset 0 2px 0 @azure,
                0 1px 2px alpha(@text_primary, 0.08),
                0 8px 20px alpha(@azure, 0.18);
    transition: opacity 200ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                transform 200ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

list, listview {{
    background-color: @view_bg_color;
    color: @view_fg_color;
}}

row,
listboxrow,
actionrow,
row.stagger-reveal-row {{
    background-color: @card_bg_color;
    color: @card_fg_color;
    border-bottom: 1px solid @border_hair;
    box-shadow: inset 0 0 0 @accent;
    transition: background-color 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                box-shadow 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                opacity 200ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                transform 200ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

.stage-pre,
row.stage-pre,
listboxrow.stage-pre,
actionrow.stage-pre,
row.stagger-reveal-row.stage-pre,
.card.stage-pre,
box.card.stage-pre,
list.boxed-list.stage-pre,
frame.stage-pre,
scrolledwindow.card.stage-pre {{
    opacity: 0;
    transform: translateY(6px);
    transition: none;
}}

row:nth-child(even) {{
    background-color: alpha(@sky, 0.18);
}}

row:hover,
listboxrow:hover,
row.activatable:hover,
.clickable-row:hover {{
    background-color: alpha(@azure, 0.14);
    box-shadow: inset 3px 0 0 @accent;
}}

row:selected,
listboxrow:selected,
row:selected:hover,
listboxrow:selected:hover,
row.activatable:selected:hover {{
    background-color: alpha(@azure, 0.22);
    box-shadow: inset 3px 0 0 @accent;
}}

row .title,
row label.title {{
    opacity: 1;
    color: @text_primary;
}}

.dim-label,
.subtitle,
row .subtitle,
row .subtitle label,
row label.subtitle {{
    opacity: 1;
    color: @text_muted;
}}

label.card,
.status-chip {{
    border-radius: 2px;
    padding: 2px 8px;
    box-shadow: none;
    font-weight: 600;
}}

.status-idle,
label.card.status-idle,
.status-chip.status-idle {{
    background-color: mix(@bg_panel, @sky, 0.28);
    border: 1px solid @text_muted;
    color: @text_muted;
    border-radius: 2px;
    padding: 2px 8px;
    box-shadow: none;
    animation: none;
}}

.status-ready,
.status-ok,
label.card.status-ready,
.status-chip.status-ready {{
    background-color: mix(@bg_panel, @state_ready, 0.16);
    border: 1px solid @state_ready;
    color: mix(@state_ready, @text_primary, 0.25);
    border-radius: 2px;
    padding: 2px 8px;
    box-shadow: none;
    animation: none;
}}

.status-active,
.status-busy,
.status-warning,
label.card.status-active,
.status-chip.status-active {{
    background-color: mix(@bg_panel, @state_active, 0.16);
    border: 1px solid @state_active;
    color: mix(@state_active, @text_primary, 0.25);
    border-radius: 2px;
    padding: 2px 8px;
    box-shadow: none;
    animation: none;
}}

.status-active,
label.card.status-active,
.status-chip.status-active {{
    animation: stage-active-breath 1.6s ease-in-out infinite alternate;
}}

.status-error,
.status-fault,
label.card.status-error,
.status-chip.status-error {{
    background-color: mix(@bg_panel, @state_error, 0.16);
    border: 1px solid @state_error;
    color: mix(@state_error, @text_primary, 0.25);
    border-radius: 2px;
    padding: 2px 8px;
    box-shadow: none;
    animation: none;
}}

toast,
toast label,
toast button {{
    background-color: @header;
    color: @header_fg;
}}

toast .heading,
toast .dim-label,
toast button label,
toast image {{
    background-color: transparent;
    color: @header_fg;
}}

toast {{
    background-image: none;
    border-radius: 150px;
    border: 1px solid alpha(@gold, 0.6);
}}

toast button:hover {{
    background-color: alpha(@header_fg, 0.14);
    color: @header_fg;
}}

toast button.circular {{
    border-radius: 9999px;
}}

entry,
entry text {{
    background-color: @bg_panel;
    color: @text_primary;
}}

entry {{
    border: 1px solid @border_hair;
    border-radius: 2px;
    box-shadow: 0 0 0 0 alpha(@accent, 0);
    transition: border-color 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                box-shadow 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

entry:focus-within {{
    border-color: @accent;
    outline: none;
    box-shadow: 0 0 0 3px alpha(@accent, 0.35);
}}

entry > text > placeholder,
text > placeholder {{
    color: @text_muted;
    opacity: 1;
}}

dropdown button {{
    border: 1px solid @sky;
    background-color: @bg_panel;
    color: @text_primary;
    box-shadow: 0 0 0 0 alpha(@accent, 0);
    transition: background-color 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                box-shadow 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                transform 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

dropdown button:hover {{
    border-color: @accent;
    background-color: @bg_raised;
}}

dropdown button:focus-visible,
dropdown button:focus-within {{
    border-color: @accent;
    outline: none;
    box-shadow: 0 0 0 3px alpha(@accent, 0.35);
}}

button.flat:disabled,
button.stakhal-btn.flat:disabled {{
    {disabled_filter_rule}
}}

button.stakhal-btn,
button.stakhal-btn.suggested-action,
button.stakhal-btn.flat {{
    box-shadow: 0 0 0 0 alpha(@accent, 0);
    transition: background-color 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                color 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                box-shadow 140ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                transform 120ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}}

button.stakhal-btn:not(.suggested-action) {{
    background-color: @bg_panel;
    border: 1px solid @sky;
    color: @accent;
}}

button.stakhal-btn.flat {{
    background-color: alpha(@bg_panel, 0.78);
    border: 1px solid alpha(@sky, 0.65);
    color: @accent;
}}

button.stakhal-btn:not(.suggested-action):hover,
button.stakhal-btn.flat:hover {{
    background-color: @bg_panel;
    background-image: linear-gradient(alpha(@sky, 0.35), alpha(@sky, 0.35));
    border-color: @accent;
    color: @accent;
    transform: translateY(-1px);
    box-shadow: 0 4px 10px alpha(@accent, 0.25);
}}

button.stakhal-btn:not(.suggested-action):active,
button.stakhal-btn.flat:active {{
    background-color: @bg_panel;
    background-image: linear-gradient(alpha(@sky, 0.45), alpha(@sky, 0.45));
    border-color: @accent;
    color: @text_primary;
    transform: scale(0.98);
    box-shadow: none;
    transition-duration: 70ms;
}}

button.stakhal-btn image,
button.flat image {{
    color: @accent;
}}

button.stakhal-btn:not(.suggested-action):active image,
button.stakhal-btn.flat:active image {{
    color: @text_primary;
}}

button.stakhal-btn.suggested-action {{
    border: 1px solid @accent;
    background-color: @accent;
    background-image: linear-gradient(180deg, mix(@accent, @bg_panel, 0.06), @accent);
    color: @bg_panel;
}}

button.stakhal-btn.suggested-action image {{
    color: @bg_panel;
}}

button.stakhal-btn.suggested-action:hover {{
    border-color: {accent_hover};
    background-image: none;
    background-color: {accent_hover};
    color: @bg_panel;
    transform: translateY(-1px);
    box-shadow: 0 4px 10px alpha(@accent, 0.35);
}}

button.stakhal-btn.suggested-action:active {{
    background-image: none;
    border-color: {accent_pressed};
    background-color: {accent_pressed};
    color: @bg_panel;
    transform: scale(0.98);
    box-shadow: none;
    transition-duration: 70ms;
}}

button.stakhal-btn.suggested-action.stage-shine {{
    background-color: @accent;
    background-image: linear-gradient(
        105deg,
        alpha(@gold_light, 0) 0%,
        alpha(@gold_light, 0) 35%,
        alpha(@gold_light, 0.48) 50%,
        alpha(@gold_light, 0) 65%,
        alpha(@gold_light, 0) 100%
    );
    background-size: 220% 100%;
    background-repeat: no-repeat;
    background-position: 120% 0%;
    animation: stage-shine-sweep 700ms cubic-bezier(0.0, 0.0, 0.2, 1.0) 1;
}}

button.stakhal-btn:focus-visible,
button.stakhal-btn.suggested-action:focus-visible,
button.stakhal-btn.flat:focus-visible {{
    outline: none;
    border-color: @accent;
    box-shadow: 0 0 0 3px alpha(@accent, 0.35);
}}

headerbar {{
    background-color: @header;
    background-image: linear-gradient(90deg, @header 0%, mix(@header, @accent, 0.6) 100%);
    color: @header_fg;
    border-bottom: 2px solid @gold;
    box-shadow: none;
}}

headerbar label,
headerbar .title,
headerbar .subtitle,
headerbar button,
headerbar image {{
    opacity: 1;
    color: @header_fg;
}}

headerbar:backdrop {{
    background-color: @header;
    background-image: linear-gradient(90deg, @header 0%, mix(@header, @accent, 0.6) 100%);
}}
"#
        ));
    }

    css
}

pub fn apply_skin(provider: &gtk4::CssProvider, palette: ui::tokens::Palette) {
    ui::tokens::set_palette(palette);
    ui::load_css(provider, &build_css(&palette));
    if adw::is_initialized() {
        let scheme = if palette == ui::tokens::Palette::STAGE {
            adw::ColorScheme::ForceLight
        } else {
            adw::ColorScheme::ForceDark
        };
        adw::StyleManager::default().set_color_scheme(scheme);
    }
}

pub fn queue_draw_all_canvases(
    widgets: &AppWidgets,
    launch_overlay_area: Option<&gtk4::DrawingArea>,
) {
    widgets.pinout_drawing_area.queue_draw();
    widgets.diagram_drawing_area.queue_draw();
    widgets.area_traceability_verify.queue_draw();
    widgets.area_flash_verify.queue_draw();
    if let Some(area) = launch_overlay_area {
        if area.parent().is_some() && area.is_visible() {
            area.queue_draw();
        }
    }
}

pub fn apply_skin_and_redraw(
    provider: &gtk4::CssProvider,
    palette: ui::tokens::Palette,
    widgets: &AppWidgets,
    launch_overlay_area: Option<&gtk4::DrawingArea>,
) {
    apply_skin(provider, palette);
    queue_draw_all_canvases(widgets, launch_overlay_area);
}

/// Walk from the focused widget up through its parents and return `true` only
/// if a widget is a `gtk4::Editable` or a `gtk4::TextView` whose `is_editable()` is true.
pub fn is_text_input_focused(focused: Option<&gtk4::Widget>) -> bool {
    let mut current = focused.cloned();
    while let Some(widget) = current {
        if widget.is::<gtk4::Editable>() {
            return true;
        }
        if let Some(tv) = widget.downcast_ref::<gtk4::TextView>() {
            if tv.is_editable() {
                return true;
            }
        }
        current = widget.parent();
    }
    false
}

/// Translate a GDK keyval and modifier state into a pure `DetectorKey`.
pub fn gdk_key_to_detector_key(
    key: gdk::Key,
    modifiers: gdk::ModifierType,
) -> easter_egg::DetectorKey {
    let is_mod = matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Hyper_L
            | gdk::Key::Hyper_R
            | gdk::Key::Caps_Lock
            | gdk::Key::Shift_Lock
            | gdk::Key::Num_Lock
            | gdk::Key::Scroll_Lock
            | gdk::Key::ISO_Level3_Shift
            | gdk::Key::ISO_Level5_Shift
    );
    if is_mod {
        return easter_egg::DetectorKey::Modifier;
    }

    let shortcut_mask = gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SUPER_MASK;
    if modifiers.intersects(shortcut_mask) {
        return easter_egg::DetectorKey::Other;
    }

    match key {
        gdk::Key::Up | gdk::Key::KP_Up => easter_egg::DetectorKey::Up,
        gdk::Key::Down | gdk::Key::KP_Down => easter_egg::DetectorKey::Down,
        gdk::Key::Left | gdk::Key::KP_Left => easter_egg::DetectorKey::Left,
        gdk::Key::Right | gdk::Key::KP_Right => easter_egg::DetectorKey::Right,
        other => match other.to_unicode() {
            Some(ch) if !ch.is_control() => easter_egg::DetectorKey::Char(ch),
            _ => easter_egg::DetectorKey::Other,
        },
    }
}

/// Attach a capture-phase key controller to the main window to detect the Konami code.
/// Always returns `glib::Propagation::Proceed` so normal shortcuts and navigation are unaffected.
pub fn setup_konami_key_controller(
    window: &adw::ApplicationWindow,
    state: &Rc<RefCell<AppState>>,
    widgets: &Rc<AppWidgets>,
    skin_ctrl: &ui::skin_overlay::SkinOverlayController,
) {
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let detector = Rc::new(RefCell::new(easter_egg::SequenceDetector::new()));
    let win_weak = window.downgrade();
    let state_rc = Rc::clone(state);
    let widgets_rc = Rc::clone(widgets);
    let skin_ctrl_cloned = skin_ctrl.clone();

    key_ctrl.connect_key_pressed(move |_, keyval, _, modifiers| {
        let Some(win) = win_weak.upgrade() else {
            return glib::Propagation::Proceed;
        };

        let focused = gtk4::prelude::RootExt::focus(&win);
        if is_text_input_focused(focused.as_ref()) {
            return glib::Propagation::Proceed;
        }

        let already_unlocked = state_rc
            .try_borrow()
            .map(|st| st.easter_egg_unlocked)
            .unwrap_or(true);
        if already_unlocked {
            return glib::Propagation::Proceed;
        }

        let key = gdk_key_to_detector_key(keyval, modifiers);
        let triggered = match detector.try_borrow_mut() {
            Ok(mut det) => det.feed(key),
            Err(_) => return glib::Propagation::Proceed,
        };

        if triggered {
            if let Ok(mut st) = state_rc.try_borrow_mut() {
                if !st.easter_egg_unlocked {
                    st.easter_egg_unlocked = true;
                    drop(st);
                    skin_ctrl_cloned.trigger_unlock();
                    let toast = adw::Toast::new("Skin unlocked");
                    widgets_rc.toast_overlay.add_toast(toast);
                }
            }
        }

        glib::Propagation::Proceed
    });

    window.add_controller(key_ctrl);
}

pub fn build_ui(app: &adw::Application) {
    build_ui_with_target(app, None);
}

pub fn build_ui_with_target(app: &adw::Application, target_override: Option<String>) {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);

    let css_provider = gtk4::CssProvider::new();
    css_provider.connect_parsing_error(|_, section, error| {
        eprintln!(
            "CSS parse error at {}:{}: {error}",
            section.start_location().lines() + 1,
            section.start_location().line_bytes() + 1
        );
    });
    apply_skin(&css_provider, ui::tokens::Palette::DEFAULT);

    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let MainPanelWidgets {
        overview_box,
        btn_browse,
        btn_load,
        btn_build,
        btn_build_flash,
        btn_enable_traceability,
        btn_call_graph,
        btn_nucleo_pinout,
        lbl_discovered_dir,
        lbl_ioc_path,
        lbl_main_c_path,
        lbl_project_name,
        lbl_mcu_family,
        lbl_mcu_name,
        lbl_adapter_badge,
        lbl_build_traceability,
        area_traceability_verify,
        lbl_periph_header,
        lbl_region_header,
        list_peripherals,
        list_user_regions,
        build_log_view,
        lbl_build_status,
        area_flash_verify,
        btn_clear_log,
        btn_serial_monitor,
        git_widgets,
    } = build_main_panel();

    let StateDiagramPanelWidgets {
        diagram_panel_box,
        btn_diagram_back,
        btn_fit_to_view,
        combo_state_machine,
        diagram_drawing_area,
        diagram_scrolled,
        lbl_selected_info,
    } = build_state_diagram_panel();

    let NucleoPinoutPanelWidgets {
        pinout_panel_box,
        btn_pinout_back,
        pinout_drawing_area,
        pinout_scrolled,
        combo_pinout_module,
    } = build_nucleo_pinout_panel();

    let SerialMonitorWidgets {
        serial_panel_box,
        btn_serial_back,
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

    let initial_transition_duration =
        ui::tokens::motion::effective_duration_ms(ui::tokens::motion::DURATION_SHORT_MS) as u32;
    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .transition_duration(initial_transition_duration)
        .build();

    stack.add_named(&overview_box, Some("overview"));
    stack.add_named(&diagram_panel_box, Some("state_diagram"));
    stack.add_named(&pinout_panel_box, Some("nucleo_pinout"));
    stack.add_named(&serial_panel_box, Some("serial_monitor"));
    stack.set_visible_child_name("overview");

    let header_bar = adw::HeaderBar::new();
    let header_overlay = gtk4::Overlay::new();
    header_overlay.set_child(Some(&header_bar));

    let toast_overlay = adw::ToastOverlay::new();

    let content_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();
    content_box.append(&header_overlay);
    content_box.append(&stack);

    let skin_overlay = gtk4::Overlay::new();
    skin_overlay.set_child(Some(&content_box));

    let launch_overlay = gtk4::Overlay::new();
    launch_overlay.set_child(Some(&skin_overlay));
    let launch_overlay_area = ui::launch_overlay::setup_launch_overlay(&launch_overlay);

    toast_overlay.set_child(Some(&launch_overlay));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(concat!("StakHAL v", env!("CARGO_PKG_VERSION")))
        .default_width(1280)
        .default_height(820)
        .content(&toast_overlay)
        .build();

    let state = Rc::new(RefCell::new(AppState::default()));
    state.borrow().project.borrow_mut().target_override = target_override;
    let widgets = Rc::new(AppWidgets {
        window: window.clone(),
        stack: stack.clone(),
        toast_overlay,
        lbl_discovered_dir,
        lbl_ioc_path,
        lbl_main_c_path,
        btn_load,
        btn_build: btn_build.clone(),
        btn_build_flash: btn_build_flash.clone(),
        btn_enable_traceability: btn_enable_traceability.clone(),
        btn_call_graph: btn_call_graph.clone(),
        btn_nucleo_pinout: btn_nucleo_pinout.clone(),
        lbl_project_name,
        lbl_mcu_family,
        lbl_mcu_name,
        lbl_adapter_badge,
        lbl_build_traceability,
        area_traceability_verify: area_traceability_verify.clone(),
        git_widgets,
        lbl_periph_header,
        lbl_region_header,
        list_peripherals,
        list_user_regions,
        build_log_view: build_log_view.clone(),
        lbl_build_status: lbl_build_status.clone(),
        area_flash_verify: area_flash_verify.clone(),
        btn_clear_log: btn_clear_log.clone(),
        diagram_drawing_area: diagram_drawing_area.clone(),
        btn_fit_to_view: btn_fit_to_view.clone(),
        diagram_scrolled: diagram_scrolled.clone(),
        combo_state_machine: combo_state_machine.clone(),
        lbl_selected_info: lbl_selected_info.clone(),
        pinout_drawing_area,
        _pinout_scrolled: pinout_scrolled,
        combo_pinout_module: combo_pinout_module.clone(),
        btn_serial_monitor: btn_serial_monitor.clone(),
        combo_port: combo_port.clone(),
        btn_refresh_ports: btn_refresh_ports.clone(),
        combo_baud: combo_baud.clone(),
        btn_connect_serial: btn_connect_serial.clone(),
        lbl_serial_status: lbl_serial_status.clone(),
        lbl_serial_git_match,
        btn_clear_serial: btn_clear_serial.clone(),
        serial_log_view: serial_log_view.clone(),
        serial_scrolled: serial_scrolled.clone(),
        entry_command: entry_command.clone(),
        btn_send_command: btn_send_command.clone(),
        box_quick_commands: box_quick_commands.clone(),
        hil,
    });

    ui::verify_stroke::setup_verify_stroke_area(&area_traceability_verify, Rc::clone(&state), true);
    ui::verify_stroke::setup_verify_stroke_area(&area_flash_verify, Rc::clone(&state), false);

    // Connect Diagram and Navigation
    ui::setup_diagram::setup_diagram_and_navigation(
        &state,
        &widgets,
        &btn_diagram_back,
        &btn_pinout_back,
        &btn_serial_back,
    );

    // Connect Project Setup (Browse & Load)
    ui::setup_project::setup_project_handlers(&btn_browse, &state, &widgets);

    // Connect Build & Flash and Traceability
    ui::setup_build_flash::setup_build_flash_handlers(&state, &widgets);

    // Connect Serial Monitor Controls
    ui::setup_serial::setup_serial_handlers(&state, &widgets);

    // Wire skin overlay controller and main-window Konami key controller
    let css_provider_swap = css_provider.clone();
    let widgets_swap = Rc::clone(&widgets);
    let launch_area_swap = launch_overlay_area.clone();
    let widgets_morph = Rc::clone(&widgets);
    let launch_area_morph = launch_overlay_area.clone();
    let skin_ctrl = ui::skin_overlay::SkinOverlayController::setup(
        &window,
        &skin_overlay,
        &header_overlay,
        Rc::new(move || {
            apply_skin_and_redraw(
                &css_provider_swap,
                ui::tokens::Palette::STAGE,
                &widgets_swap,
                launch_area_swap.as_ref(),
            );
        }),
    );
    skin_ctrl.set_shine_target(&widgets.btn_build_flash);
    skin_ctrl.set_on_palette_redraw(Rc::new(move || {
        queue_draw_all_canvases(&widgets_morph, launch_area_morph.as_ref());
    }));
    ui::skin_overlay::register_stack_header_flash(&stack, &skin_ctrl);
    setup_konami_key_controller(&window, &state, &widgets, &skin_ctrl);

    window.present();

    // Check last_project.json on startup
    ui::setup_project::check_last_project(&state, &widgets);
}

pub(crate) fn clear_box_children(bx: &gtk4::Box) {
    while let Some(child) = bx.first_child() {
        bx.remove(&child);
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use gtk4::gdk;
    use std::path::{Path, PathBuf};

    pub(crate) fn require_display(test_name: &str) -> Option<gdk::Display> {
        let require = std::env::var("STAKHAL_REQUIRE_DISPLAY").as_deref() == Ok("1");
        if let Err(err) = gtk4::init() {
            if !gtk4::is_initialized() {
                let msg = format!("{test_name}: GTK display not available ({err})");
                if require {
                    panic!("STAKHAL_REQUIRE_DISPLAY=1: {msg}");
                }
                eprintln!("skipping {msg}");
                return None;
            }
        }
        match gdk::Display::default() {
            Some(display) => Some(display),
            None => {
                let msg = format!("{test_name}: GDK default display not available");
                if require {
                    panic!("STAKHAL_REQUIRE_DISPLAY=1: {msg}");
                }
                eprintln!("skipping {msg}");
                None
            }
        }
    }

    pub(crate) fn resolve_external_or_fixture(
        test_name: &str,
        env_var: &str,
        default_fixture: &Path,
    ) -> PathBuf {
        let require_external = std::env::var("STAKHAL_REQUIRE_EXTERNAL").as_deref() == Ok("1");
        if let Ok(val) = std::env::var(env_var) {
            let path = PathBuf::from(&val);
            assert!(
                path.is_dir(),
                "{test_name}: {env_var} points to missing directory ({val})"
            );
            return path;
        }

        assert!(
            !require_external,
            "STAKHAL_REQUIRE_EXTERNAL=1: {test_name}: {env_var} is not set"
        );

        assert!(
            default_fixture.is_dir(),
            "{test_name}: vendored fixture directory missing at {}",
            default_fixture.display()
        );
        default_fixture.to_path_buf()
    }

    pub(crate) fn require_external_tool(test_name: &str, tool: &str, available: bool) -> bool {
        if available {
            return true;
        }
        let require = std::env::var("STAKHAL_REQUIRE_EXTERNAL").as_deref() == Ok("1");
        let msg = format!("{test_name}: {tool} not on PATH");
        if require {
            panic!("STAKHAL_REQUIRE_EXTERNAL=1: {msg}");
        }
        eprintln!("skipping {msg}");
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stakhal_core::ir::schema::load_project;
    use std::path::{Path, PathBuf};

    #[test]
    fn test_serial_monitor_baud_auto_detection() {
        let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/aa_ns_stm_port");
        let main_c_path = fixture_dir.join("Core/Src/main.c");

        let uart_info = stakhal_core::source::detect_console_uart(&main_c_path)
            .expect("should detect console UART in aa_ns_stm_port");
        assert_eq!(uart_info.uart_instance, "huart2");
        assert_eq!(uart_info.baud_rate, 115200);
    }

    #[test]
    fn test_serial_rx_captures_build_hash() {
        let state = Rc::new(RefCell::new(AppState::default()));
        let bt_cell = Rc::clone(&state.borrow().build_trace);
        assert_eq!(bt_cell.borrow().captured_build_hash, None);
        assert!(!bt_cell.borrow().is_captured_hash_dirty);

        let test_line = "STAKHAL_BUILD: a41f5f7-dirty\r\n";
        if let Some((hash, is_dirty)) = toolchain::traceability::parse_build_banner_line(test_line)
        {
            let mut bt = bt_cell.borrow_mut();
            bt.captured_build_hash = Some(hash);
            bt.is_captured_hash_dirty = is_dirty;
        }

        assert_eq!(
            bt_cell.borrow().captured_build_hash.as_deref(),
            Some("a41f5f7-dirty")
        );
        assert!(bt_cell.borrow().is_captured_hash_dirty);

        // Test clean hash
        let clean_line = "STAKHAL_BUILD: a41f5f7\r\n";
        if let Some((hash, is_dirty)) = toolchain::traceability::parse_build_banner_line(clean_line)
        {
            let mut bt = bt_cell.borrow_mut();
            bt.captured_build_hash = Some(hash);
            bt.is_captured_hash_dirty = is_dirty;
        }

        assert_eq!(
            bt_cell.borrow().captured_build_hash.as_deref(),
            Some("a41f5f7")
        );
        assert!(!bt_cell.borrow().is_captured_hash_dirty);
    }

    #[test]
    fn test_reproduce_run_flash_stage_double_borrow() {
        let state = Rc::new(RefCell::new(AppState::default()));
        let finished = Some((true, Some(0)));
        let bt_cell = Rc::clone(&state.borrow().build_trace);

        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some((success, _code)) = finished {
                let mut bt = bt_cell.borrow_mut();
                bt.build_in_progress = false;
                let _has_bs = bt.has_build_system;

                if success {
                    // Simulates re-borrowing the same cell while bt is still held alive:
                    let _reborrow = bt_cell.borrow_mut();
                }
            }
        }));

        assert!(
            panic_res.is_err(),
            "Expected double-borrow panic when bt is not dropped before re-borrowing build_trace cell"
        );
    }

    #[test]
    fn test_run_flash_stage_borrow_released_before_reconnect() {
        let state = Rc::new(RefCell::new(AppState::default()));
        let finished = Some((true, Some(0)));
        let bt_cell = Rc::clone(&state.borrow().build_trace);

        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some((success, _code)) = finished {
                let has_build_system = {
                    let mut bt = bt_cell.borrow_mut();
                    bt.build_in_progress = false;
                    bt.has_build_system
                };
                let _ = has_build_system;

                if success {
                    // Simulates auto_reconnect_serial_after_flash(&state, ...):
                    let _session = state.borrow().serial.borrow_mut().serial_session.take();
                }
            }
        }));

        assert!(
            panic_res.is_ok(),
            "Expected borrow to be dropped cleanly so auto-reconnect can borrow state mutably"
        );
    }

    #[test]
    fn test_rapid_project_reload_during_active_flash_is_structurally_immune() {
        let state = Rc::new(RefCell::new(AppState::default()));

        // Simulate active background flash holding or updating BuildTraceState
        let bt_cell = Rc::clone(&state.borrow().build_trace);
        let mut bt_guard = bt_cell.borrow_mut();
        bt_guard.build_in_progress = true;

        // While flash has build_trace actively borrowed, user triggers rapid project reload:
        let reload_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // 1. Mutate ProjectState
            {
                let proj_cell = Rc::clone(&state.borrow().project);
                let mut proj = proj_cell.borrow_mut();
                proj.project_dir = Some(PathBuf::from("/fake/path"));
            }

            // 2. Mutate DiagramCanvasState via helper
            state.borrow().with_canvas_state_mut(|canvas| {
                canvas.selected_state_machine = 1;
                canvas.diagram_zoom = 1.5;
                canvas.diagram_needs_fit = true;
            });

            // 3. Read back ProjectState
            let loaded_dir = state.borrow().project.borrow().project_dir.clone();
            assert_eq!(loaded_dir, Some(PathBuf::from("/fake/path")));
        }));

        assert!(
            reload_res.is_ok(),
            "Rapid project reload during active flash must succeed without RefCell collision"
        );

        // Flash concludes and releases build_trace
        bt_guard.build_in_progress = false;
        drop(bt_guard);
        assert!(!state.borrow().build_trace.borrow().build_in_progress);
    }

    fn make_active_test_hil_config() -> toolchain::hil_runner::HilConfig {
        toolchain::hil_runner::HilConfig {
            iterations: 3,
            steps: vec![toolchain::hil_runner::HilStep::new(
                "GO",
                toolchain::hil_runner::StepGate::FixedDelayMs(50),
                1000,
            )],
            ..toolchain::hil_runner::HilConfig::default()
        }
    }

    #[test]
    fn test_project_reload_stops_and_resets_active_hil_runner() {
        let state = Rc::new(RefCell::new(AppState::default()));
        let now = std::time::Instant::now();

        {
            let st = state.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.hil_runner
                .start(make_active_test_hil_config(), now)
                .expect("start HIL runner");
            ser.hil_tick_active = true;
        }
        assert_eq!(
            state.borrow().serial.borrow().hil_runner.status(),
            toolchain::hil_runner::HilStatus::Running
        );

        // Even while build_trace is borrowed, project reload stops & resets serial HIL runner
        let bt_cell = Rc::clone(&state.borrow().build_trace);
        let _bt_guard = bt_cell.borrow_mut();

        let actions = state
            .borrow()
            .serial
            .borrow_mut()
            .stop_and_reset_hil(std::time::Instant::now());

        assert!(
            actions.iter().any(|a| matches!(
                a,
                toolchain::hil_runner::HilAction::SendEmergencyStop { .. }
            )),
            "Expected emergency stop action when stopping active HIL runner on project reload"
        );
        let st = state.borrow();
        let ser = st.serial.borrow();
        assert_eq!(
            ser.hil_runner.status(),
            toolchain::hil_runner::HilStatus::Idle
        );
        assert!(!ser.hil_tick_active);
        assert!(ser.hil_runner.fault_reason().is_none());
    }

    #[test]
    fn test_flash_preparation_stops_and_resets_active_hil_runner() {
        let state = Rc::new(RefCell::new(AppState::default()));
        let now = std::time::Instant::now();
        let (tx_cmd, rx_cmd) = std::sync::mpsc::channel();

        {
            let st = state.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.on_serial_connected(toolchain::serial::ActiveSerialSession {
                port_name: "/dev/ttyACM0".to_string(),
                baud_rate: 115200,
                tx_cmd,
            });
            ser.hil_runner
                .start(make_active_test_hil_config(), now)
                .expect("start HIL runner");
            ser.hil_tick_active = true;
        }

        // Before flashing: stop & reset HIL runner, then intentionally disconnect serial
        let stop_actions = state
            .borrow()
            .serial
            .borrow_mut()
            .stop_and_reset_hil(std::time::Instant::now());
        assert!(stop_actions.iter().any(|a| matches!(
            a,
            toolchain::hil_runner::HilAction::SendEmergencyStop { .. }
        )));

        {
            let st = state.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.begin_intentional_disconnect();
        }
        assert!(matches!(
            rx_cmd.try_recv(),
            Ok(toolchain::serial::SerialTxCommand::Disconnect)
        ));

        let (intentional, disconnect_actions) = state
            .borrow()
            .serial
            .borrow_mut()
            .finish_disconnect(std::time::Instant::now());
        assert!(intentional);
        assert!(disconnect_actions.is_empty());

        let st = state.borrow();
        let ser = st.serial.borrow();
        assert_eq!(
            ser.hil_runner.status(),
            toolchain::hil_runner::HilStatus::Idle
        );
        assert!(!ser.is_serial_connected);
        assert!(ser.hil_runner.fault_reason().is_none());
    }

    #[test]
    fn test_intentional_serial_disconnect_does_not_fault_while_cable_unplug_faults() {
        let now = std::time::Instant::now();

        // Case A: User clicks Disconnect -> stopped cleanly, NOT Faulted
        let state_intentional = Rc::new(RefCell::new(AppState::default()));
        let (tx_cmd, rx_cmd) = std::sync::mpsc::channel();
        {
            let st = state_intentional.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.on_serial_connected(toolchain::serial::ActiveSerialSession {
                port_name: "/dev/ttyACM0".to_string(),
                baud_rate: 115200,
                tx_cmd,
            });
            ser.hil_runner
                .start(make_active_test_hil_config(), now)
                .expect("start HIL runner");
            ser.hil_tick_active = true;
            ser.begin_intentional_disconnect();
        }
        assert!(matches!(
            rx_cmd.try_recv(),
            Ok(toolchain::serial::SerialTxCommand::Disconnect)
        ));

        let (was_intentional, actions) = state_intentional
            .borrow()
            .serial
            .borrow_mut()
            .finish_disconnect(now);
        assert!(was_intentional);
        assert!(!actions.is_empty());
        {
            let st = state_intentional.borrow();
            let ser = st.serial.borrow();
            assert_eq!(
                ser.hil_runner.status(),
                toolchain::hil_runner::HilStatus::Stopped
            );
            assert!(ser.hil_runner.fault_reason().is_none());
            assert!(!ser.hil_tick_active);
            assert!(!ser.is_serial_connected);
        }

        // Case B: Cable unplugged (no begin_intentional_disconnect) -> Faulted with SerialDisconnected
        let state_unplug = Rc::new(RefCell::new(AppState::default()));
        let (tx_unplug, _rx_unplug) = std::sync::mpsc::channel();
        {
            let st = state_unplug.borrow();
            let mut ser = st.serial.borrow_mut();
            ser.on_serial_connected(toolchain::serial::ActiveSerialSession {
                port_name: "/dev/ttyACM0".to_string(),
                baud_rate: 115200,
                tx_cmd: tx_unplug,
            });
            ser.hil_runner
                .start(make_active_test_hil_config(), now)
                .expect("start HIL runner");
        }

        let (was_intentional_unplug, unplug_actions) = state_unplug
            .borrow()
            .serial
            .borrow_mut()
            .finish_disconnect(now);
        assert!(!was_intentional_unplug);
        assert!(!unplug_actions.iter().any(|a| matches!(
            a,
            toolchain::hil_runner::HilAction::SendEmergencyStop { .. }
        )));
        assert!(unplug_actions
            .iter()
            .any(|a| matches!(a, toolchain::hil_runner::HilAction::LogMessage(_))));
        {
            let st = state_unplug.borrow();
            let ser = st.serial.borrow();
            assert_eq!(
                ser.hil_runner.status(),
                toolchain::hil_runner::HilStatus::Faulted
            );
            assert!(matches!(
                ser.hil_runner.fault_reason(),
                Some(toolchain::hil_runner::HilFaultReason::SerialDisconnected { .. })
            ));
        }
    }

    #[test]
    fn test_successful_flash_serial_auto_reconnect_structural_independence() {
        let state = Rc::new(RefCell::new(AppState::default()));
        let finished = Some((true, Some(0)));
        let bt_cell = Rc::clone(&state.borrow().build_trace);

        // Pre-configure serial state
        state.borrow().serial.borrow_mut().selected_serial_baud = 115200;
        state.borrow().serial.borrow_mut().is_serial_connected = true;

        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some((success, _code)) = finished {
                // Simulate holding bt alive across the reconnect boundary (the exact prior bug)
                let mut bt = bt_cell.borrow_mut();
                bt.build_in_progress = false;
                let _has_bs = bt.has_build_system;

                if success {
                    // Under monolithic AppState, this crashed because bt was held alive.
                    // Under the domain split, serial is a separate cell, so this is structurally immune.
                    let ser_cell = Rc::clone(&state.borrow().serial);
                    let mut ser = ser_cell.borrow_mut();
                    ser.is_serial_connected = false;
                    let _session = ser.serial_session.take();
                    ser.selected_serial_port = Some("/dev/ttyACM0".to_string());
                }
            }
        }));

        assert!(
            panic_res.is_ok(),
            "Flash stage triggering serial auto-reconnect must never collide because cells are split"
        );
        assert!(!state.borrow().serial.borrow().is_serial_connected);
        assert_eq!(
            state
                .borrow()
                .serial
                .borrow()
                .selected_serial_port
                .as_deref(),
            Some("/dev/ttyACM0")
        );
    }

    #[test]
    fn test_f446_project_loading_enables_pinout_btn() {
        let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/stakhal_blink_f446re");
        let ioc_path = fixture_dir.join("stakhal_blink_f446re.ioc");
        let main_c_path = fixture_dir.join("Core/Src/main.c");

        let project =
            load_project(&ioc_path, &main_c_path).expect("Failed to load f446 fixture project");
        assert!(project.meta.mcu_name.to_uppercase().contains("F446"));

        let loc = stakhal_core::nucleo_pinout::lookup_pin("PA5");
        assert!(loc.is_some());
        let pin_loc = loc.unwrap();
        assert_eq!(pin_loc.morpho, Some(("CN10", 11)));
        assert_eq!(pin_loc.arduino, Some(("CN5", 6, "D13")));
    }

    #[test]
    fn test_multi_machine_loading_and_selection_aa_ns_stm_port() {
        let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/aa_ns_stm_port");
        let ioc_path = fixture_dir.join("aa_ns_stm_port.ioc");
        let main_c_path = fixture_dir.join("Core/Src/main.c");

        let project =
            load_project(&ioc_path, &main_c_path).expect("Failed to load aa_ns_stm_port project");
        assert_eq!(
            project.state_machines.len(),
            2,
            "Expected exactly 2 state machines"
        );

        // Verify machine 0: AlignState (state)
        let sm0 = &project.state_machines[0];
        assert_eq!(sm0.enum_def.name, "AlignState");
        assert_eq!(sm0.display_name, "AlignState (state)");
        assert_eq!(sm0.states.len(), 12); // 11 variants + synthetic SYSTEM FAULT
        let layout0 = stakhal_core::graph::compute_state_machine_layout(sm0)
            .expect("AlignState layout should succeed");
        assert_eq!(layout0.nodes.len(), 12);
        assert!(layout0.nodes.contains_key("SYSTEM FAULT"));

        // Verify machine 1: HatchState (hatchState)
        let sm1 = &project.state_machines[1];
        assert_eq!(sm1.enum_def.name, "HatchState");
        assert_eq!(sm1.display_name, "HatchState (hatchState)");
        assert_eq!(sm1.states.len(), 3);
        let layout1 = stakhal_core::graph::compute_state_machine_layout(sm1)
            .expect("HatchState layout should succeed");
        assert_eq!(layout1.nodes.len(), 3);
        assert!(!layout1.nodes.contains_key("SYSTEM FAULT"));
    }

    #[test]
    fn test_render_snapshots() {
        // 1. State diagram rendering test
        let surface_sm = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1400, 900)
            .expect("surface create");
        let cr_sm = gtk4::cairo::Context::new(&surface_sm).expect("cr create");
        let state_sm = Rc::new(RefCell::new(AppState::default()));
        let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/docking_firmware_v2");
        let ioc_path = fixture_dir.join("docking_firmware_v2.ioc");
        let main_c_path = fixture_dir.join("Core/Src/main.c");
        if let Ok(project) = load_project(&ioc_path, &main_c_path) {
            state_sm.borrow().project.borrow_mut().loaded_project = Some(project);
            state_sm.borrow().with_canvas_state_mut(|c| {
                c.selected_state_node = Some("GOING".to_string());
            });
            ui::state_diagram::draw::draw_state_diagram(&cr_sm, 1400.0, 900.0, &state_sm);
            surface_sm.flush();
        }

        // 2. Nucleo pinout rendering test
        let surface_pin = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1400, 850)
            .expect("surface create");
        let cr_pin = gtk4::cairo::Context::new(&surface_pin).expect("cr create");
        let state_pin = Rc::new(RefCell::new(AppState::default()));
        let f446_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/stakhal_blink_f446re");
        let f446_ioc = f446_dir.join("stakhal_blink_f446re.ioc");
        let f446_main = f446_dir.join("Core/Src/main.c");
        if let Ok(project) = load_project(&f446_ioc, &f446_main) {
            state_pin.borrow().project.borrow_mut().loaded_project = Some(project);
            state_pin.borrow().with_canvas_state_mut(|c| {
                c.hovered_pinout_pin = Some(("CN10".to_string(), 11));
                c.hovered_pinout_mouse = Some((600.0, 300.0));
            });
            ui::nucleo_pinout::draw::draw_nucleo_pinout(&cr_pin, 1400.0, 850.0, &state_pin);
            surface_pin.flush();
        }

        // 3. Nucleo pinout module filter snapshots (aa_ns_stm_port)
        let aa_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/aa_ns_stm_port");
        let aa_ioc = aa_dir.join("aa_ns_stm_port.ioc");
        let aa_main = aa_dir.join("Core/Src/main.c");
        if let Ok(project) = load_project(&aa_ioc, &aa_main) {
            let artifact_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target")
                })
                .join("test-artifacts");
            std::fs::create_dir_all(&artifact_dir)
                .expect("failed to create test-artifacts directory");

            // All modules
            let surf_all =
                gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1400, 850)
                    .expect("surface");
            let cr_all = gtk4::cairo::Context::new(&surf_all).expect("cr");
            let st_all = Rc::new(RefCell::new(AppState::default()));
            st_all.borrow().with_canvas_state_mut(|c| {
                c.selected_pinout_module = None;
            });
            st_all.borrow().project.borrow_mut().loaded_project = Some(project.clone());
            ui::nucleo_pinout::draw::draw_nucleo_pinout(&cr_all, 1400.0, 850.0, &st_all);
            surf_all.flush();
            let mut f = std::fs::File::create(artifact_dir.join("pinout_all_modules.png"))
                .expect("create pinout_all_modules.png");
            surf_all
                .write_to_png(&mut f)
                .expect("write pinout_all_modules.png");

            // Hatch module
            let surf_hatch =
                gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1400, 850)
                    .expect("surface");
            let cr_hatch = gtk4::cairo::Context::new(&surf_hatch).expect("cr");
            let st_hatch = Rc::new(RefCell::new(AppState::default()));
            st_hatch.borrow().with_canvas_state_mut(|c| {
                c.selected_pinout_module = Some("hatch".to_string());
                c.hovered_pinout_pin = Some(("CN10".to_string(), 16)); // GRIP_IN1
                c.hovered_pinout_mouse = Some((850.0, 320.0));
            });
            st_hatch.borrow().project.borrow_mut().loaded_project = Some(project.clone());
            ui::nucleo_pinout::draw::draw_nucleo_pinout(&cr_hatch, 1400.0, 850.0, &st_hatch);
            surf_hatch.flush();
            let mut f = std::fs::File::create(artifact_dir.join("pinout_module_hatch.png"))
                .expect("create pinout_module_hatch.png");
            surf_hatch
                .write_to_png(&mut f)
                .expect("write pinout_module_hatch.png");

            // 4. State diagram orthogonal snapshots: docking_firmware_v2
            if let Ok(dock_proj) = load_project(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join(
                    "../stakhal-core/tests/fixtures/docking_firmware_v2/docking_firmware_v2.ioc",
                ),
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../stakhal-core/tests/fixtures/docking_firmware_v2/Core/Src/main.c"),
            ) {
                let sm = dock_proj.state_machines[0].clone();
                let layout = stakhal_core::graph::compute_state_machine_layout(&sm)
                    .expect("docking layout should succeed");
                let w = (layout.width as i32).max(1400);
                let h = (layout.height as i32).max(900);

                let surf_dock =
                    gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, w, h)
                        .expect("surf");
                let cr_dock = gtk4::cairo::Context::new(&surf_dock).expect("cr");
                let st_dock = Rc::new(RefCell::new(AppState::default()));
                st_dock.borrow().with_canvas_state_mut(|c| {
                    c.state_diagram_layout = Some(layout.clone());
                    c.diagram_bounds = (w, h);
                    c.diagram_zoom = 1.0;
                    c.diagram_pan_x = 40.0;
                    c.diagram_pan_y = 40.0;
                    c.selected_state_node = None;
                });
                st_dock.borrow().project.borrow_mut().loaded_project = Some(dock_proj.clone());
                ui::state_diagram::draw::draw_state_diagram(&cr_dock, w as f64, h as f64, &st_dock);
                surf_dock.flush();
                let mut f = std::fs::File::create(artifact_dir.join("orthogonal_docking_v2.png"))
                    .expect("create orthogonal_docking_v2.png");
                surf_dock
                    .write_to_png(&mut f)
                    .expect("write orthogonal_docking_v2.png");

                // Docking with GOING selected
                let surf_dock_sel =
                    gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, w, h)
                        .expect("surf");
                let cr_dock_sel = gtk4::cairo::Context::new(&surf_dock_sel).expect("cr");
                let st_dock_sel = Rc::new(RefCell::new(AppState::default()));
                st_dock_sel.borrow().with_canvas_state_mut(|c| {
                    c.state_diagram_layout = Some(layout);
                    c.diagram_bounds = (w, h);
                    c.diagram_zoom = 1.0;
                    c.diagram_pan_x = 40.0;
                    c.diagram_pan_y = 40.0;
                    c.selected_state_node = Some("GOING".to_string());
                });
                st_dock_sel.borrow().project.borrow_mut().loaded_project = Some(dock_proj);
                ui::state_diagram::draw::draw_state_diagram(
                    &cr_dock_sel,
                    w as f64,
                    h as f64,
                    &st_dock_sel,
                );
                surf_dock_sel.flush();
                let mut f =
                    std::fs::File::create(artifact_dir.join("orthogonal_docking_v2_selected.png"))
                        .expect("create orthogonal_docking_v2_selected.png");
                surf_dock_sel
                    .write_to_png(&mut f)
                    .expect("write orthogonal_docking_v2_selected.png");
            }

            // 5. State diagram orthogonal snapshots: aa_ns_stm_port (AlignState)
            {
                let sm_align = project
                    .state_machines
                    .iter()
                    .find(|s| s.enum_def.name.contains("Align"))
                    .unwrap_or(&project.state_machines[0])
                    .clone();
                let layout_align = stakhal_core::graph::compute_state_machine_layout(&sm_align)
                    .expect("AlignState layout should succeed");
                let w = (layout_align.width as i32).max(1400);
                let h = (layout_align.height as i32).max(900);

                let surf_align =
                    gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, w, h)
                        .expect("surf");
                let cr_align = gtk4::cairo::Context::new(&surf_align).expect("cr");
                let st_align = Rc::new(RefCell::new(AppState::default()));
                st_align.borrow().with_canvas_state_mut(|c| {
                    c.state_diagram_layout = Some(layout_align.clone());
                    c.diagram_bounds = (w, h);
                    c.diagram_zoom = 1.0;
                    c.diagram_pan_x = 40.0;
                    c.diagram_pan_y = 40.0;
                    c.selected_state_node = None;
                });
                st_align.borrow().project.borrow_mut().loaded_project = Some(project.clone());
                ui::state_diagram::draw::draw_state_diagram(
                    &cr_align, w as f64, h as f64, &st_align,
                );
                surf_align.flush();
                let mut f = std::fs::File::create(artifact_dir.join("orthogonal_aa_ns_align.png"))
                    .expect("create orthogonal_aa_ns_align.png");
                surf_align
                    .write_to_png(&mut f)
                    .expect("write orthogonal_aa_ns_align.png");

                // AlignState with RETURNING selected (shows RETURNING -> RECOVERY cross-lane edge)
                let surf_align_ret =
                    gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, w, h)
                        .expect("surf");
                let cr_align_ret = gtk4::cairo::Context::new(&surf_align_ret).expect("cr");
                let st_align_ret = Rc::new(RefCell::new(AppState::default()));
                st_align_ret.borrow().with_canvas_state_mut(|c| {
                    c.state_diagram_layout = Some(layout_align);
                    c.diagram_bounds = (w, h);
                    c.diagram_zoom = 1.0;
                    c.diagram_pan_x = 40.0;
                    c.diagram_pan_y = 40.0;
                    c.selected_state_node = Some("RETURNING".to_string());
                });
                st_align_ret.borrow().project.borrow_mut().loaded_project = Some(project);
                ui::state_diagram::draw::draw_state_diagram(
                    &cr_align_ret,
                    w as f64,
                    h as f64,
                    &st_align_ret,
                );
                surf_align_ret.flush();
                let mut f =
                    std::fs::File::create(artifact_dir.join("orthogonal_aa_ns_align_selected.png"))
                        .expect("create orthogonal_aa_ns_align_selected.png");
                surf_align_ret
                    .write_to_png(&mut f)
                    .expect("write orthogonal_aa_ns_align_selected.png");
            }

            // Verify all 6 snapshot artifacts were written and are non-empty
            for name in &[
                "pinout_all_modules.png",
                "pinout_module_hatch.png",
                "orthogonal_docking_v2.png",
                "orthogonal_docking_v2_selected.png",
                "orthogonal_aa_ns_align.png",
                "orthogonal_aa_ns_align_selected.png",
            ] {
                let p = artifact_dir.join(name);
                assert!(
                    p.exists(),
                    "Expected render snapshot {} to exist",
                    p.display()
                );
                assert!(
                    std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false),
                    "Expected render snapshot {} to be non-empty",
                    p.display()
                );
            }
        }
    }

    #[test]
    fn test_navigate_stack_duration_tuning() {
        if crate::test_support::require_display("test_navigate_stack_duration_tuning").is_none() {
            return;
        }
        let stack = gtk4::Stack::new();
        let label_a = gtk4::Label::new(Some("A"));
        let label_b = gtk4::Label::new(Some("B"));
        stack.add_named(&label_a, Some("a"));
        stack.add_named(&label_b, Some("b"));

        // 1. Forward navigation with animations enabled
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_enable_animations(true);
        }
        navigate_stack(&stack, "b", gtk4::StackTransitionType::SlideLeft);

        let expected_duration =
            ui::tokens::motion::effective_duration_ms(ui::tokens::motion::DURATION_SHORT_MS) as u32;
        assert_eq!(stack.transition_duration(), expected_duration);
        assert_eq!(
            stack.transition_type(),
            gtk4::StackTransitionType::Crossfade
        );
        assert_eq!(label_b.margin_start(), 10);
        assert_eq!(label_b.margin_end(), 0);

        // 2. Backward navigation
        navigate_stack(&stack, "a", gtk4::StackTransitionType::SlideRight);
        assert_eq!(stack.transition_duration(), expected_duration);
        assert_eq!(
            stack.transition_type(),
            gtk4::StackTransitionType::Crossfade
        );
        // Previous child margins reset to 0, and incoming child has margin_end = 10
        assert_eq!(label_b.margin_start(), 0);
        assert_eq!(label_b.margin_end(), 0);
        assert_eq!(label_a.margin_end(), 10);
        assert_eq!(label_a.margin_start(), 0);

        // 3. Margin animation completes and resets to 0
        let win = gtk4::Window::new();
        win.set_child(Some(&stack));
        win.present();

        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(260) {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        while glib::MainContext::default().iteration(false) {}
        assert_eq!(label_a.margin_start(), 0);
        assert_eq!(label_a.margin_end(), 0);

        // 4. Reduced-motion path: instant cut with no residual margin
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        navigate_stack(&stack, "b", gtk4::StackTransitionType::SlideLeft);
        assert_eq!(stack.transition_duration(), 0);
        assert_eq!(stack.visible_child_name().as_deref(), Some("b"));
        assert_eq!(label_b.margin_start(), 0);
        assert_eq!(label_b.margin_end(), 0);
        assert_eq!(label_a.margin_start(), 0);
        assert_eq!(label_a.margin_end(), 0);

        // Restore system animation settings
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_enable_animations(true);
        }
    }

    #[test]
    fn test_live_state_highlighting_matching() {
        let ioc_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/docking_firmware_v2/docking_firmware_v2.ioc");
        let main_c_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../stakhal-core/tests/fixtures/docking_firmware_v2/Core/Src/main.c");
        let project = load_project(&ioc_path, &main_c_path).unwrap();
        assert!(!project.state_machines.is_empty());
        let sm = &project.state_machines[0];
        let known_nodes = &sm.states;

        // 1. Verify exact state lines match
        assert_eq!(
            crate::toolchain::traceability::parse_state_transition_line("HOLD\r\n", known_nodes),
            Some("HOLD".to_string())
        );
        assert_eq!(
            crate::toolchain::traceability::parse_state_transition_line(
                "RETURNED\r\n",
                known_nodes
            ),
            Some("RETURNED".to_string())
        );

        // 2. Verify unrelated printfs do not match
        assert_eq!(
            crate::toolchain::traceability::parse_state_transition_line(
                "FAULT: motor jam\r\n",
                known_nodes
            ),
            None
        );
        assert_eq!(
            crate::toolchain::traceability::parse_state_transition_line("Z1 HIT\r\n", known_nodes),
            None
        );

        // 3. Test AppState updates: silent tracking vs live highlight & pulse animation
        let st = AppState::default();
        st.project.borrow_mut().loaded_project = Some(project.clone());
        st.serial.borrow_mut().is_serial_connected = true;

        // Stream in a matching state line
        let line = "HOLD\r\n";
        if let Some(matched) =
            crate::toolchain::traceability::parse_state_transition_line(line, known_nodes)
        {
            st.with_canvas_state_mut(|c| {
                let prev_node = c.live_state_node.clone();
                c.live_state_node = Some(matched.clone());
                c.selected_state_node = Some(matched);
                if let Some(prev) = prev_node {
                    if prev != "HOLD" {
                        c.edge_pulse_animation =
                            Some((prev, "HOLD".to_string(), std::time::Instant::now()));
                    }
                }
            });
        }
        assert_eq!(
            st.with_canvas_state(|c| c.live_state_node.clone())
                .as_deref(),
            Some("HOLD")
        );
        assert_eq!(
            st.with_canvas_state(|c| c.selected_state_node.clone())
                .as_deref(),
            Some("HOLD")
        );
        assert!(st.with_canvas_state(|c| c.edge_pulse_animation.is_none()));

        // Next state line: transition from HOLD -> RETURNED (prev != matched)
        let line2 = "RETURNED\r\n";
        if let Some(matched) =
            crate::toolchain::traceability::parse_state_transition_line(line2, known_nodes)
        {
            st.with_canvas_state_mut(|c| {
                let prev_node = c.live_state_node.clone();
                c.live_state_node = Some(matched.clone());
                c.selected_state_node = Some(matched.clone());
                if let Some(prev) = prev_node {
                    if prev != matched {
                        c.edge_pulse_animation = Some((prev, matched, std::time::Instant::now()));
                    }
                }
            });
        }
        assert_eq!(
            st.with_canvas_state(|c| c.live_state_node.clone())
                .as_deref(),
            Some("RETURNED")
        );
        assert_eq!(
            st.with_canvas_state(|c| c.selected_state_node.clone())
                .as_deref(),
            Some("RETURNED")
        );
        let pulse = st.with_canvas_state(|c| c.edge_pulse_animation.clone());
        assert!(pulse.is_some());
        let (p_from, p_to, _) = pulse.unwrap();
        assert_eq!(p_from, "HOLD");
        assert_eq!(p_to, "RETURNED");

        // Same state line again: no transition pulse
        let line3 = "RETURNED\r\n";
        if let Some(matched) =
            crate::toolchain::traceability::parse_state_transition_line(line3, known_nodes)
        {
            st.with_canvas_state_mut(|c| {
                let prev_node = c.live_state_node.clone();
                c.live_state_node = Some(matched.clone());
                c.selected_state_node = Some(matched.clone());
                if let Some(prev) = prev_node {
                    if prev != matched {
                        c.edge_pulse_animation = Some((prev, matched, std::time::Instant::now()));
                    } else {
                        c.edge_pulse_animation = None;
                    }
                }
            });
        }
        assert!(st.with_canvas_state(|c| c.edge_pulse_animation.is_none()));
    }

    #[test]
    fn test_build_css_default_palette_byte_identical() {
        const CURRENT_CSS: &str = r#"
@define-color bg_void #0A0D10;
@define-color bg_panel #14181C;
@define-color border_hair #262C31;
@define-color text_primary #E4E7EA;
@define-color text_muted #6B7378;
@define-color state_ready #34D399;
@define-color state_active #F5A623;
@define-color state_error #E5484D;
@define-color accent #4FD1C5;

* {
    font-family: 'IBM Plex Sans', -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif;
    font-size: 13px;
    border-radius: 0px;
    box-shadow: none;
}

window, dialog {
    background-color: @bg_void;
    color: @text_primary;
}

windowcontrols button {
    border: none;
    background: transparent;
    border-radius: 0px;
}

windowcontrols button:hover {
    border: none;
    background: transparent;
}

/* Panel and Card Containers */
.card, frame, scrolledwindow.card, box.card {
    background-color: @bg_panel;
    border: 1px solid @border_hair;
    border-radius: 0px;
}

/* Buttons */
button.stakhal-btn {
    font-family: 'IBM Plex Sans', sans-serif;
    font-weight: 500;
    border: 1px solid @border_hair;
    background-color: @bg_panel;
    color: @text_primary;
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    border-radius: 2px;
}

button.stakhal-btn:hover {
    border-color: @accent;
    background-color: #1a2026;
    color: #ffffff;
}

button.stakhal-btn:active {
    background-color: #262C31;
}

button.stakhal-btn.suggested-action {
    border: 1px solid @accent;
    background-color: @accent;
    color: @bg_void;
    font-weight: 600;
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    border-radius: 2px;
}

button.stakhal-btn.suggested-action:hover {
    border-color: #5fe3d7;
    background-color: #5fe3d7;
    color: @bg_void;
}

button.stakhal-btn.suggested-action:active {
    background-color: #3bb3a8;
}

button.stakhal-btn.flat {
    border: 1px solid transparent;
    background-color: transparent;
    color: @text_muted;
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    border-radius: 2px;
}

button.stakhal-btn.flat:hover {
    border-color: @border_hair;
    background-color: @bg_panel;
    color: @text_primary;
}

button.stakhal-btn.flat:active {
    background-color: #1a2026;
}

/* Rows and ListBoxes */
row, listboxrow, actionrow {
    border-radius: 0px;
    transition: none;
    border-bottom: 1px solid @border_hair;
}

.stagger-reveal-row {
    transition: opacity 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}

.clickable-row {
    transition: color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 100ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}

.clickable-row:hover {
    background-color: #1a2026;
}

.clickable-row:active {
    background-color: #262C31;
}

/* Data / Monospace Typography Split */
textview, textview text, .data-mono, .data-mono * {
    font-family: 'JetBrains Mono', 'DejaVu Sans Mono', 'Liberation Mono', monospace;
    font-size: 12px;
}

textview text {
    background-color: @bg_panel;
    color: @text_primary;
}

.dim-label {
    color: @text_muted;
}

.title-1, .title-2, .title-3, .title-4, .heading {
    font-family: 'IBM Plex Sans', sans-serif;
    color: @text_primary;
    font-weight: 600;
}

/* Status Chips and Badges */
label.card, .status-chip {
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
    padding: 2px 8px;
}

/* Strictly Reserved Status Classes (signal only, never decoration) */
.status-ready, .status-ok {
    color: @state_ready;
    font-weight: 600;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}

.status-active, .status-busy, .status-warning {
    color: @state_active;
    font-weight: 600;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}

.status-error, .status-fault {
    color: @state_error;
    font-weight: 600;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}

.status-idle {
    color: @text_muted;
    transition: color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                background-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0),
                border-color 180ms cubic-bezier(0.0, 0.0, 0.2, 1.0);
}

.implicit-badge {
    font-family: 'JetBrains Mono', monospace;
    color: @text_muted;
    background-color: #1a2026;
    border: 1px solid @border_hair;
    border-radius: 2px;
    padding: 2px 6px;
}

dropdown button {
    border: 1px solid @border_hair;
    background-color: @bg_panel;
    color: @text_primary;
    border-radius: 2px;
    font-family: 'IBM Plex Sans', sans-serif;
}
"#;

        let generated = build_css(&ui::tokens::Palette::DEFAULT);
        assert_eq!(generated, CURRENT_CSS);
        assert_eq!(generated.as_bytes(), CURRENT_CSS.as_bytes());
    }

    #[test]
    fn test_build_css_stage_contains_adwaita_overrides_and_uses_text_strong() {
        let stage = ui::tokens::Palette::STAGE;
        let css = build_css_for(&stage, 16);

        assert!(
            !css.contains("color: #ffffff;"),
            "Stage CSS must replace hover literal #ffffff with text_strong"
        );
        assert!(
            css.contains(&format!("color: {};", stage.text_strong.hex())),
            "Stage CSS must use Palette::STAGE.text_strong in button hover"
        );

        for name in [
            "window_bg_color",
            "window_fg_color",
            "view_bg_color",
            "view_fg_color",
            "headerbar_bg_color",
            "headerbar_fg_color",
            "headerbar_border_color",
            "headerbar_backdrop_color",
            "card_bg_color",
            "card_fg_color",
            "dialog_bg_color",
            "dialog_fg_color",
            "popover_bg_color",
            "popover_fg_color",
            "accent_bg_color",
            "accent_fg_color",
            "accent_color",
        ] {
            assert!(
                css.contains(&format!("@define-color {name} ")),
                "Stage CSS must override libadwaita named color {name}"
            );
        }

        assert!(
            css.contains(":root {") && css.contains("--headerbar-bg-color: @headerbar_bg_color;"),
            "Stage CSS must override libadwaita :root custom properties"
        );
        assert!(
            css.contains("linear-gradient(180deg, @bg_panel 0%, mix(@bg_void, @azure, 0.28) 100%)"),
            "Stage CSS must include static vertical window gradient via mix()"
        );
        assert!(
            css.contains("border-bottom: 2px solid @gold;"),
            "Stage CSS must style headerbar bottom border from gold"
        );
    }

    #[test]
    fn test_build_css_stage_contrast_fixes() {
        let css = build_css_for(&ui::tokens::Palette::STAGE, 16);
        for needle in [
            "--dim-opacity: 100%;",
            "--disabled-opacity: 75%;",
            ".dim-label,",
            "row label.subtitle",
            "toast label,",
            "toast .heading,",
            "border-radius: 150px;",
            "entry text",
            "entry:focus-within",
            "entry > text > placeholder",
            "opacity: 1;",
            "linear-gradient(90deg, @header 0%, mix(@header, @accent, 0.6) 100%)",
            ".title-3,",
            "inset 0 2px 0 @azure",
            "row:nth-child(even)",
            "inset 3px 0 0 @accent;",
            ".status-idle,",
            ".status-ready,",
            ".status-active,",
            ".status-error,",
            "mix(@accent, @bg_panel, 0.06)",
            "button.stakhal-btn image",
        ] {
            assert!(
                css.contains(needle),
                "Stage CSS missing contrast rule fragment: {needle}"
            );
        }

        let def = build_css(&ui::tokens::Palette::DEFAULT);
        assert!(
            !def.contains("--dim-opacity"),
            "DEFAULT CSS must remain unchanged"
        );
        assert!(
            !def.contains("toast {"),
            "DEFAULT CSS must remain unchanged"
        );
    }

    #[test]
    fn test_build_css_for_pre_4_16_omits_custom_properties() {
        let stage_15 = build_css_for(&ui::tokens::Palette::STAGE, 15);
        assert!(
            !stage_15.contains(":root"),
            "GTK < 4.16 Stage CSS must omit :root"
        );
        assert!(
            !stage_15.contains("var("),
            "GTK < 4.16 Stage CSS must omit var()"
        );
        assert!(
            !stage_15.contains("--"),
            "GTK < 4.16 Stage CSS must omit custom properties (--*)"
        );
        assert!(
            stage_15.contains("filter: opacity(0.75);"),
            "GTK < 4.16 Stage CSS must emit literal opacity filter"
        );
        assert_eq!(
            build_css_for(&ui::tokens::Palette::STAGE, 6),
            stage_15,
            "GTK 4.6 Stage CSS must match GTK 4.15 Stage CSS"
        );
        assert_eq!(
            build_css_for(&ui::tokens::Palette::STAGE, 14),
            stage_15,
            "GTK 4.14 Stage CSS must match GTK 4.15 Stage CSS"
        );
        assert_eq!(
            build_css_for(&ui::tokens::Palette::DEFAULT, 15),
            build_css_for(&ui::tokens::Palette::DEFAULT, 16),
            "DEFAULT CSS must be identical for GTK 4.15 and 4.16"
        );
    }

    #[test]
    fn test_build_css_stage_responsive_interactions() {
        let css = build_css(&ui::tokens::Palette::STAGE);
        for needle in [
            "@keyframes stage-active-breath",
            "0 0 0 3px alpha(@gold_deep, 0.35);",
            "box-shadow: inset 0 0 0 @accent;",
            "background-color 140ms",
            "box-shadow 140ms",
            "box-shadow: 0 0 0 0 alpha(@accent, 0);",
            "box-shadow: 0 0 0 3px alpha(@accent, 0.35);",
            "transform: translateY(-1px);",
            "0 4px 10px alpha(@accent, 0.25);",
            "0 4px 10px alpha(@accent, 0.35);",
            "transform: scale(0.98);",
            "transition-duration: 70ms;",
            "border: 1px solid alpha(@gold, 0.6);",
            "dropdown button:focus-visible,",
            "animation: stage-active-breath 1.6s ease-in-out infinite alternate;",
            "animation: none;",
        ] {
            assert!(
                css.contains(needle),
                "Stage CSS missing responsive interaction rule: {needle}"
            );
        }

        let def = build_css(&ui::tokens::Palette::DEFAULT);
        for stage_only in [
            "stage-active-breath",
            "stage-shine-sweep",
            "stage-pre",
            "translateY(-1px)",
            "scale(0.98)",
        ] {
            assert!(
                !def.contains(stage_only),
                "DEFAULT CSS must not contain Stage rule {stage_only}"
            );
        }
    }

    #[test]
    fn test_stage_accent_background_wcag_contrast() {
        let stage = ui::tokens::Palette::STAGE;
        let bg_void = stage.bg_void.rgb();
        let accent = stage.accent.rgb();
        let accent_hover = stage.accent_hover.rgb();
        let accent_pressed = stage.accent_pressed.rgb();

        fn srgb_to_linear(c: f64) -> f64 {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }

        fn relative_luminance(rgb: (f64, f64, f64)) -> f64 {
            let r = srgb_to_linear(rgb.0);
            let g = srgb_to_linear(rgb.1);
            let b = srgb_to_linear(rgb.2);
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }

        fn contrast_ratio(c1: (f64, f64, f64), c2: (f64, f64, f64)) -> f64 {
            let l1 = relative_luminance(c1);
            let l2 = relative_luminance(c2);
            let lighter = l1.max(l2);
            let darker = l1.min(l2);
            (lighter + 0.05) / (darker + 0.05)
        }

        let ratio_acc = contrast_ratio(bg_void, accent);
        let ratio_hover = contrast_ratio(bg_void, accent_hover);
        let ratio_pressed = contrast_ratio(bg_void, accent_pressed);

        assert!(
            ratio_acc >= 4.5,
            "bg_void vs accent must be >= 4.5, got {ratio_acc}"
        );
        assert!(
            ratio_hover >= 4.5,
            "bg_void vs accent_hover must be >= 4.5, got {ratio_hover}"
        );
        assert!(
            ratio_pressed >= 4.5,
            "bg_void vs accent_pressed must be >= 4.5, got {ratio_pressed}"
        );
    }

    #[test]
    fn test_gdk_key_to_detector_key_mapping() {
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::Up, gdk::ModifierType::empty()),
            easter_egg::DetectorKey::Up
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::Down, gdk::ModifierType::empty()),
            easter_egg::DetectorKey::Down
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::Left, gdk::ModifierType::empty()),
            easter_egg::DetectorKey::Left
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::Right, gdk::ModifierType::empty()),
            easter_egg::DetectorKey::Right
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::b, gdk::ModifierType::empty()),
            easter_egg::DetectorKey::Char('b')
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::A, gdk::ModifierType::SHIFT_MASK),
            easter_egg::DetectorKey::Char('A')
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::Shift_L, gdk::ModifierType::empty()),
            easter_egg::DetectorKey::Modifier
        );
        assert_eq!(
            gdk_key_to_detector_key(gdk::Key::a, gdk::ModifierType::CONTROL_MASK),
            easter_egg::DetectorKey::Other
        );
    }
}
