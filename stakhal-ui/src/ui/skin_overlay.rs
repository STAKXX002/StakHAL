//! Secret Stage skin unlock color-morph and header shimmer effects.
//!
//! Transitions UI widgets and Cairo canvases smoothly from `Palette::DEFAULT` to
//! `Palette::STAGE` when the secret unlock triggers:
//! - Element color morph: temporarily attaches a user-priority GTK4 CSS transition
//!   provider (`0ms -> 35ms -> 65ms` tier cascade across window/header, cards/titles,
//!   and buttons/rows over `~300ms`, zero screenshot capture and zero opacity hiding),
//!   paired with per-frame `Palette::lerp` redraws for Cairo canvases over
//!   `MORPH_DURATION_MS` (280 ms, `ease_out_cubic`), plus a one-shot button shine.
//! - Header shimmer: a thin strip along the header bottom edge (`height_request <= 3`,
//!   `Align::Start` positioned at the bottom edge) sweeping a gold highlight every 8 seconds
//!   at alpha `<= 0.25`, stopping its tick callback when inactive or hidden and resuming
//!   on activation.
//!
//! All effects collapse immediately (instant swap, no transition provider, no shimmer)
//! when reduced motion is active via `tokens::motion::is_animations_enabled()`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::cairo;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;

use super::tokens;

pub const MORPH_DURATION_MS: f64 = 300.0;
pub const SHINE_DURATION_MS: u64 = 700;
const MORPH_FRAME_INTERVAL: Duration = Duration::from_millis(15);

pub const HEADER_FLASH_DURATION_MS: f64 = 600.0;
pub const HEADER_FLASH_MAX_ALPHA: f64 = 0.6;

pub const SHIMMER_PERIOD_SECS: f64 = 8.0;
pub const SHIMMER_SWEEP_SECS: f64 = 1.2;
pub const SHIMMER_MAX_ALPHA: f64 = 0.25;
pub const SHIMMER_STRIP_HEIGHT: i32 = 2;
const SHIMMER_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Eased `[0.0, 1.0]` progress for the palette color morph at `elapsed_ms`.
pub fn morph_progress(elapsed_ms: f64) -> f64 {
    if !elapsed_ms.is_finite() || elapsed_ms <= 0.0 {
        return 0.0;
    }
    let linear = (elapsed_ms / MORPH_DURATION_MS).clamp(0.0, 1.0);
    tokens::motion::ease_out_cubic(linear).clamp(0.0, 1.0)
}

fn morph_tier_progress(linear_t: f64, delay_frac: f64, span_frac: f64) -> f64 {
    if !linear_t.is_finite() || linear_t <= delay_frac || span_frac <= 0.0 {
        return 0.0;
    }
    let u = ((linear_t - delay_frac) / span_frac).clamp(0.0, 1.0);
    tokens::motion::ease_out_cubic(u).clamp(0.0, 1.0)
}

fn lerp_rgb(a: (f64, f64, f64), b: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    let tc = t.clamp(0.0, 1.0);
    (
        (a.0 + (b.0 - a.0) * tc).clamp(0.0, 1.0),
        (a.1 + (b.1 - a.1) * tc).clamp(0.0, 1.0),
        (a.2 + (b.2 - a.2) * tc).clamp(0.0, 1.0),
    )
}

fn rgb_hex(rgb: (f64, f64, f64)) -> String {
    let r = (rgb.0.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb.1.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb.2.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn rgba_css(rgb: (f64, f64, f64), alpha: f64) -> String {
    let r = (rgb.0.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb.1.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb.2.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("rgba({r}, {g}, {b}, {:.3})", alpha.clamp(0.0, 1.0))
}

/// Generate a compact user-priority CSS color snapshot for linear morph progress `t in [0.0, 1.0]`.
///
/// Sweeps elements in three overlapping tiers without reparsing the main stylesheet or hiding
/// widgets: window & headerbar (`0.00..=0.78`), cards & titles (`0.10..=0.90`), and interactive
/// controls & rows (`0.18..=1.00`).
pub fn morph_frame_css(from: &tokens::Palette, to: &tokens::Palette, linear_t: f64) -> String {
    let tc = if linear_t.is_finite() {
        linear_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let t_frame = morph_tier_progress(tc, 0.0, 0.78);
    let t_cards = morph_tier_progress(tc, 0.10, 0.80);
    let t_ctrl = morph_tier_progress(tc, 0.18, 0.82);

    // Tier 1: Window vertical gradient & headerbar
    let win_bg = rgb_hex(lerp_rgb(from.bg_void.rgb(), to.bg_void.rgb(), t_frame));
    let win_top = rgb_hex(lerp_rgb(from.bg_void.rgb(), to.bg_panel.rgb(), t_frame));
    let stage_bottom = lerp_rgb(to.bg_void.rgb(), to.azure.rgb(), 0.28);
    let win_bot = rgb_hex(lerp_rgb(from.bg_void.rgb(), stage_bottom, t_frame));
    let win_fg = rgb_hex(lerp_rgb(
        from.text_primary.rgb(),
        to.text_primary.rgb(),
        t_frame,
    ));
    let hdr_bg = rgb_hex(lerp_rgb(from.header.rgb(), to.header.rgb(), t_frame));
    let hdr_fg = rgb_hex(lerp_rgb(from.header_fg.rgb(), to.header_fg.rgb(), t_frame));
    let hdr_border = rgb_hex(lerp_rgb(from.border_hair.rgb(), to.gold.rgb(), t_frame));

    // Tier 2: Cards, frames, and section titles
    let card_bg = rgb_hex(lerp_rgb(from.bg_panel.rgb(), to.bg_panel.rgb(), t_cards));
    let card_border = rgb_hex(lerp_rgb(from.border_hair.rgb(), to.sky.rgb(), t_cards));
    let card_top_glow = rgba_css(to.azure.rgb(), t_cards);
    let card_shadow_sm = rgba_css(to.text_primary.rgb(), 0.08 * t_cards);
    let card_shadow_lg = rgba_css(to.azure.rgb(), 0.18 * t_cards);
    let title_fg = rgb_hex(lerp_rgb(
        from.text_primary.rgb(),
        to.text_primary.rgb(),
        t_cards,
    ));
    let title_wash = rgba_css(to.sky.rgb(), 0.65 * t_cards);
    let title_bar = rgba_css(to.gold.rgb(), t_cards);

    // Tier 3: Buttons, rows, labels, inputs
    let ctrl_bg = rgb_hex(lerp_rgb(from.bg_panel.rgb(), to.bg_panel.rgb(), t_ctrl));
    let ctrl_fg = rgb_hex(lerp_rgb(
        from.text_primary.rgb(),
        to.text_primary.rgb(),
        t_ctrl,
    ));
    let ctrl_muted = rgb_hex(lerp_rgb(from.text_muted.rgb(), to.text_muted.rgb(), t_ctrl));
    let ctrl_border = rgb_hex(lerp_rgb(
        from.border_hair.rgb(),
        to.border_hair.rgb(),
        t_ctrl,
    ));
    let ctrl_sky_border = rgb_hex(lerp_rgb(from.border_hair.rgb(), to.sky.rgb(), t_ctrl));
    let cta_bg = rgb_hex(lerp_rgb(from.accent.rgb(), to.accent.rgb(), t_ctrl));
    let cta_fg = rgb_hex(lerp_rgb(from.bg_void.rgb(), to.bg_void.rgb(), t_ctrl));

    format!(
        r#"
window, dialog {{
    background-color: {win_bg};
    background-image: linear-gradient(180deg, {win_top} 0%, {win_bot} 100%);
    color: {win_fg};
}}
headerbar,
headerbar > windowhandle,
headerbar > windowhandle > box {{
    background-color: {hdr_bg};
    background-image: none;
    color: {hdr_fg};
    border-bottom-color: {hdr_border};
}}
headerbar * {{
    color: {hdr_fg};
}}
.title-3,
.title-4 {{
    color: {title_fg};
    background-image: linear-gradient(90deg, {title_wash}, rgba(160, 211, 234, 0));
    box-shadow: inset 3px 0 0 {title_bar};
}}
.card,
box.card,
list.boxed-list,
frame,
scrolledwindow.card {{
    background-color: {card_bg};
    border-color: {card_border};
    box-shadow: inset 0 2px 0 {card_top_glow},
                0 1px 2px {card_shadow_sm},
                0 8px 20px {card_shadow_lg};
}}
list, listview, row, listboxrow, actionrow, row.stagger-reveal-row {{
    background-color: {ctrl_bg};
    color: {ctrl_fg};
    border-bottom-color: {ctrl_border};
}}
label {{
    color: {ctrl_fg};
}}
.dim-label, .subtitle, row .subtitle, row .subtitle label, row label.subtitle {{
    color: {ctrl_muted};
}}
button.stakhal-btn {{
    background-color: {ctrl_bg};
    border-color: {ctrl_border};
    color: {ctrl_fg};
}}
button.stakhal-btn.suggested-action {{
    background-color: {cta_bg};
    border-color: {cta_bg};
    color: {cta_fg};
}}
entry, entry text, textview text {{
    background-color: {ctrl_bg};
    color: {ctrl_fg};
    border-color: {ctrl_border};
}}
dropdown button {{
    background-color: {ctrl_bg};
    color: {ctrl_fg};
    border-color: {ctrl_sky_border};
}}
"#
    )
}

/// Pure clock managing frame-rate capping and pause/resume for tick-driven effects.
#[derive(Debug, Clone)]
pub struct AnimationClock {
    accumulated_secs: f64,
    last_step_at: Option<Instant>,
    last_draw_at: Option<Instant>,
    paused: bool,
    min_frame_interval: Duration,
}

impl AnimationClock {
    pub fn new(min_frame_interval: Duration) -> Self {
        Self {
            accumulated_secs: 0.0,
            last_step_at: None,
            last_draw_at: None,
            paused: true,
            min_frame_interval,
        }
    }

    /// Pause clock progression at `now` (accumulating any active delta first).
    pub fn pause(&mut self, now: Instant) {
        if !self.paused {
            if let Some(prev) = self.last_step_at {
                self.accumulated_secs += now.saturating_duration_since(prev).as_secs_f64();
            }
            self.last_step_at = None;
            self.paused = true;
        }
    }

    /// Resume clock progression from `now`, ensuring the next tick draws promptly.
    pub fn resume(&mut self, now: Instant) {
        if self.paused {
            self.paused = false;
            self.last_step_at = Some(now);
            self.last_draw_at = None;
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn phase_secs(&self) -> f64 {
        self.accumulated_secs
    }

    /// Advance phase time and return `true` if a frame should be drawn (not paused and interval met).
    pub fn tick(&mut self, now: Instant) -> bool {
        if self.paused {
            return false;
        }

        if let Some(prev) = self.last_step_at {
            self.accumulated_secs += now.saturating_duration_since(prev).as_secs_f64();
        }
        self.last_step_at = Some(now);

        let should_draw = match self.last_draw_at {
            None => true,
            Some(prev_draw) => now.saturating_duration_since(prev_draw) >= self.min_frame_interval,
        };
        if should_draw {
            self.last_draw_at = Some(now);
        }
        should_draw
    }
}

/// Active header bottom-edge shimmer parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShimmerFrame {
    pub center_frac: f64,
    pub half_width_frac: f64,
    pub peak_alpha: f64,
}

/// Compute shimmer sweep state for `elapsed_secs` within an 8-second cycle.
/// Returns `None` outside the active sweep window.
pub fn compute_shimmer_frame(elapsed_secs: f64) -> Option<ShimmerFrame> {
    let t = elapsed_secs.max(0.0).rem_euclid(SHIMMER_PERIOD_SECS);
    if t > SHIMMER_SWEEP_SECS {
        return None;
    }

    let u = (t / SHIMMER_SWEEP_SECS).clamp(0.0, 1.0);
    let eased = tokens::motion::ease_out_cubic(u);
    let center_frac = -0.15 + 1.30 * eased;
    let half_width_frac = 0.14;
    let envelope = (std::f64::consts::PI * u).sin().max(0.0);
    let peak_alpha = (0.22 * envelope).min(SHIMMER_MAX_ALPHA);

    if peak_alpha <= 0.001 {
        return None;
    }

    Some(ShimmerFrame {
        center_frac,
        half_width_frac,
        peak_alpha,
    })
}

/// Compute one-shot golden header flash sweep state for `elapsed_secs` within 600 ms.
pub fn compute_header_flash_frame(elapsed_secs: f64) -> Option<ShimmerFrame> {
    let duration_secs = HEADER_FLASH_DURATION_MS / 1000.0;
    if !elapsed_secs.is_finite() || elapsed_secs < 0.0 || elapsed_secs > duration_secs {
        return None;
    }

    let u = (elapsed_secs / duration_secs).clamp(0.0, 1.0);
    let eased = tokens::motion::ease_out_cubic(u);
    let center_frac = -0.15 + 1.30 * eased;
    let half_width_frac = 0.18;
    let envelope = (std::f64::consts::PI * u).sin().max(0.0);
    let peak_alpha = (HEADER_FLASH_MAX_ALPHA * envelope).clamp(0.0, HEADER_FLASH_MAX_ALPHA);

    if peak_alpha <= 0.001 {
        return None;
    }

    Some(ShimmerFrame {
        center_frac,
        half_width_frac,
        peak_alpha,
    })
}

fn draw_gold_sweep_strip(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    frame: ShimmerFrame,
    alpha_cap: f64,
    rgb: (f64, f64, f64),
) {
    let (r, g, b) = rgb;
    let cx = frame.center_frac * width;
    let hw = (frame.half_width_frac * width).max(16.0);
    let alpha = frame.peak_alpha.clamp(0.0, alpha_cap);

    let grad = cairo::LinearGradient::new(cx - hw, 0.0, cx + hw, 0.0);
    grad.add_color_stop_rgba(0.0, r, g, b, 0.0);
    grad.add_color_stop_rgba(0.5, r, g, b, alpha);
    grad.add_color_stop_rgba(1.0, r, g, b, 0.0);

    let _ = cr.set_source(&grad);
    cr.rectangle(0.0, (height - 1.0).max(0.0), width, 1.0);
    let _ = cr.fill();
}

/// Render the 1px gold shimmer highlight along the bottom edge of the header strip.
pub fn draw_header_shimmer(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    elapsed_secs: f64,
    pal: &tokens::Palette,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }

    let Some(frame) = compute_shimmer_frame(elapsed_secs) else {
        return;
    };

    draw_gold_sweep_strip(cr, width, height, frame, SHIMMER_MAX_ALPHA, pal.gold.rgb());
}

/// Render the 1px one-shot golden flash along the bottom edge of the header strip.
pub fn draw_header_flash(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    elapsed_secs: f64,
    pal: &tokens::Palette,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }

    let Some(frame) = compute_header_flash_frame(elapsed_secs) else {
        return;
    };

    draw_gold_sweep_strip(
        cr,
        width,
        height,
        frame,
        HEADER_FLASH_MAX_ALPHA,
        pal.gold_light.rgb(),
    );
}

struct SkinOverlayInner {
    window: adw::ApplicationWindow,
    shimmer_area: gtk4::DrawingArea,
    unlocked: Cell<bool>,
    closed: Cell<bool>,
    effects_active: Cell<bool>,
    morph_active: Cell<bool>,
    morph_provider: RefCell<Option<gtk4::CssProvider>>,
    shimmer_clock: RefCell<AnimationClock>,
    shimmer_running: Cell<bool>,
    shimmer_tick_running: Cell<bool>,
    shimmer_gen: Cell<u64>,
    sleep_gen: Cell<u64>,
    shimmer_was_drawing: Cell<bool>,
    flash_start: Cell<Option<Instant>>,
    shine_target: RefCell<Option<glib::WeakRef<gtk4::Button>>>,
    on_palette_redraw: RefCell<Option<Rc<dyn Fn()>>>,
    on_skin_swap: Rc<dyn Fn()>,
}

/// Manages the Stage element color-morph unlock transition and header bottom-edge shimmer.
#[derive(Clone)]
pub struct SkinOverlayController(Rc<SkinOverlayInner>);

/// Weak reference to a `SkinOverlayController` for cycle-free stack navigation hooks.
#[derive(Clone)]
pub struct WeakSkinOverlayController(std::rc::Weak<SkinOverlayInner>);

impl WeakSkinOverlayController {
    pub fn upgrade(&self) -> Option<SkinOverlayController> {
        self.0.upgrade().map(SkinOverlayController)
    }
}

type StackFlashHook = (glib::WeakRef<gtk4::Stack>, WeakSkinOverlayController);

thread_local! {
    static STACK_FLASH_HOOKS: RefCell<Vec<StackFlashHook>> = const { RefCell::new(Vec::new()) };
}

/// Associate `stack` with `ctrl` so every `navigate_stack` call while unlocked
/// triggers the header gold flash without altering navigation signatures.
pub fn register_stack_header_flash(stack: &gtk4::Stack, ctrl: &SkinOverlayController) {
    let weak_stack = stack.downgrade();
    let weak_ctrl = ctrl.downgrade();
    STACK_FLASH_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        hooks.retain(|(s, c)| s.upgrade().is_some() && c.upgrade().is_some());
        hooks.retain(|(s, _)| s.upgrade().as_ref() != Some(stack));
        hooks.push((weak_stack, weak_ctrl));
    });
}

/// Trigger the one-shot golden header flash for the controller bound to `stack`, if any.
pub fn trigger_stack_header_flash(stack: &gtk4::Stack) {
    let target: Option<SkinOverlayController> = STACK_FLASH_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        hooks.retain(|(s, c)| s.upgrade().is_some() && c.upgrade().is_some());
        hooks.iter().find_map(|(s, c)| {
            (s.upgrade().as_ref() == Some(stack))
                .then(|| c.upgrade())
                .flatten()
        })
    });
    if let Some(ctrl) = target {
        ctrl.trigger_header_flash();
    }
}

/// Return whether the controller registered for `stack` currently has an active header flash.
pub fn is_stack_header_flash_active(stack: &gtk4::Stack) -> bool {
    let target: Option<SkinOverlayController> = STACK_FLASH_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        hooks.retain(|(s, c)| s.upgrade().is_some() && c.upgrade().is_some());
        hooks.iter().find_map(|(s, c)| {
            (s.upgrade().as_ref() == Some(stack))
                .then(|| c.upgrade())
                .flatten()
        })
    });
    target.is_some_and(|ctrl| ctrl.is_header_flash_active())
}

impl SkinOverlayController {
    /// Wire the thin pass-through header shimmer overlay onto `header_overlay` and track `window`.
    pub fn setup(
        window: &adw::ApplicationWindow,
        _skin_overlay: &gtk4::Overlay,
        header_overlay: &gtk4::Overlay,
        on_skin_swap: Rc<dyn Fn()>,
    ) -> Self {
        let shimmer_area = gtk4::DrawingArea::builder()
            .height_request(SHIMMER_STRIP_HEIGHT)
            .valign(gtk4::Align::Start)
            .vexpand(false)
            .hexpand(true)
            .can_target(false)
            .can_focus(false)
            .build();
        header_overlay.add_overlay(&shimmer_area);
        header_overlay.set_measure_overlay(&shimmer_area, false);

        let shimmer_for_pos = shimmer_area.clone();
        header_overlay.connect_get_child_position(move |ov, child| {
            if child == shimmer_for_pos.upcast_ref::<gtk4::Widget>() {
                let w = ov.width().max(1);
                let h = ov.height().max(SHIMMER_STRIP_HEIGHT);
                let y = (h - SHIMMER_STRIP_HEIGHT).max(0);
                return Some(gdk::Rectangle::new(0, y, w, SHIMMER_STRIP_HEIGHT));
            }
            None
        });

        let inner = Rc::new(SkinOverlayInner {
            window: window.clone(),
            shimmer_area: shimmer_area.clone(),
            unlocked: Cell::new(false),
            closed: Cell::new(false),
            effects_active: Cell::new(false),
            morph_active: Cell::new(false),
            morph_provider: RefCell::new(None),
            shimmer_clock: RefCell::new(AnimationClock::new(SHIMMER_FRAME_INTERVAL)),
            shimmer_running: Cell::new(false),
            shimmer_tick_running: Cell::new(false),
            shimmer_gen: Cell::new(0),
            sleep_gen: Cell::new(0),
            shimmer_was_drawing: Cell::new(false),
            flash_start: Cell::new(None),
            shine_target: RefCell::new(None),
            on_palette_redraw: RefCell::new(None),
            on_skin_swap,
        });

        {
            let weak_draw = Rc::downgrade(&inner);
            shimmer_area.set_draw_func(move |_, cr, w, h| {
                let Some(inner) = weak_draw.upgrade() else {
                    return;
                };
                if !inner.effects_active.get() || !tokens::motion::is_animations_enabled() {
                    return;
                }
                let phase = inner.shimmer_clock.borrow().phase_secs();
                let pal = tokens::palette();
                draw_header_shimmer(cr, w as f64, h as f64, phase, &pal);
                if let Some(start) = inner.flash_start.get() {
                    let elapsed = start.elapsed().as_secs_f64();
                    if elapsed * 1000.0 <= HEADER_FLASH_DURATION_MS {
                        draw_header_flash(cr, w as f64, h as f64, elapsed, &pal);
                    } else {
                        inner.flash_start.set(None);
                    }
                }
            });
        }

        let controller = Self(inner);

        let ctrl_active = controller.clone();
        window.connect_is_active_notify(move |_| {
            ctrl_active.sync_loop_state();
        });

        let ctrl_visible = controller.clone();
        window.connect_visible_notify(move |_| {
            ctrl_visible.sync_loop_state();
        });

        let ctrl_close = controller.clone();
        window.connect_close_request(move |_| {
            ctrl_close.0.closed.set(true);
            ctrl_close.0.effects_active.set(false);
            ctrl_close.cleanup_morph_provider();
            ctrl_close.stop_loops(Instant::now());
            glib::Propagation::Proceed
        });

        controller
    }

    pub fn downgrade(&self) -> WeakSkinOverlayController {
        WeakSkinOverlayController(Rc::downgrade(&self.0))
    }

    /// Register the primary button (e.g. Build & Flash) for the one-time unlock shine.
    pub fn set_shine_target(&self, button: &gtk4::Button) {
        self.0.shine_target.replace(Some(button.downgrade()));
    }

    /// Register a callback that schedules canvas redraws during the `Palette::lerp` morph.
    pub fn set_on_palette_redraw(&self, redraw: Rc<dyn Fn()>) {
        self.0.on_palette_redraw.replace(Some(redraw));
    }

    pub fn shimmer_area(&self) -> &gtk4::DrawingArea {
        &self.0.shimmer_area
    }

    pub fn is_effects_active(&self) -> bool {
        self.0.effects_active.get()
    }

    pub fn is_morph_active(&self) -> bool {
        self.0.morph_active.get()
    }

    pub fn is_shimmer_running(&self) -> bool {
        self.0.shimmer_running.get()
    }

    pub fn is_shimmer_tick_active(&self) -> bool {
        self.0.shimmer_tick_running.get()
    }

    pub fn is_header_flash_active(&self) -> bool {
        self.0
            .flash_start
            .get()
            .is_some_and(|s| s.elapsed().as_secs_f64() * 1000.0 <= HEADER_FLASH_DURATION_MS)
    }

    /// Trigger a one-shot 600 ms golden header sweep when unlocked and animations are enabled.
    pub fn trigger_header_flash(&self) {
        if self.0.closed.get()
            || !self.0.effects_active.get()
            || !tokens::motion::is_animations_enabled()
        {
            return;
        }
        self.0.flash_start.set(Some(Instant::now()));
        self.0.sleep_gen.set(self.0.sleep_gen.get().wrapping_add(1));
        self.sync_loop_state();
        self.0.shimmer_area.queue_draw();
    }

    fn redraw_palettes(&self) {
        if let Some(cb) = self.0.on_palette_redraw.borrow().as_ref() {
            cb();
        }
    }

    fn cleanup_morph_provider(&self) {
        self.0.morph_active.set(false);
        if let Some(provider) = self.0.morph_provider.borrow_mut().take() {
            let display = gtk4::prelude::WidgetExt::display(&self.0.window);
            gtk4::style_context_remove_provider_for_display(&display, &provider);
        }
    }

    fn trigger_button_shine(&self) {
        if let Some(btn) = self
            .0
            .shine_target
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            btn.add_css_class("stage-shine");
            let btn_weak = btn.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(SHINE_DURATION_MS), move || {
                if let Some(b) = btn_weak.upgrade() {
                    b.remove_css_class("stage-shine");
                }
            });
        }
    }

    /// Trigger the skin unlock sequence once. Subsequent calls are no-ops.
    pub fn trigger_unlock(&self) {
        if self.0.unlocked.replace(true) {
            return;
        }

        if !tokens::motion::is_animations_enabled() {
            // Reduced motion: instant swap, no morph transitions, no shimmer/shine.
            (self.0.on_skin_swap)();
            tokens::set_palette(tokens::Palette::STAGE);
            self.redraw_palettes();
            return;
        }

        // Smoothly morph all UI element colors and Cairo palettes across 300 ms using a tiny
        // user-priority CSS color provider paired with Palette::lerp (no screenshot capture).
        let from_pal = tokens::Palette::DEFAULT;
        let to_pal = tokens::Palette::STAGE;

        let morph_provider = gtk4::CssProvider::new();
        morph_provider.connect_parsing_error(|_, section, err| {
            eprintln!(
                "morph CSS parse error at {}:{}: {err}",
                section.start_location().lines() + 1,
                section.start_location().line_bytes() + 1
            );
        });
        morph_provider.load_from_string(&morph_frame_css(&from_pal, &to_pal, 0.0));
        let display = gtk4::prelude::WidgetExt::display(&self.0.window);
        gtk4::style_context_add_provider_for_display(
            &display,
            &morph_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_USER,
        );
        self.0.morph_provider.replace(Some(morph_provider.clone()));
        self.0.morph_active.set(true);

        (self.0.on_skin_swap)();
        self.trigger_button_shine();
        self.0.effects_active.set(true);
        self.0.flash_start.set(Some(Instant::now()));
        self.sync_loop_state();

        tokens::set_palette(from_pal);
        self.redraw_palettes();

        let start_time: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let last_step_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let ctrl_tick = self.clone();
        self.0.window.add_tick_callback(move |_, _| {
            let now = Instant::now();
            let start = match start_time.get() {
                Some(s) => s,
                None => {
                    start_time.set(Some(now));
                    now
                }
            };

            if ctrl_tick.0.closed.get() || !tokens::motion::is_animations_enabled() {
                tokens::set_palette(to_pal);
                ctrl_tick.redraw_palettes();
                ctrl_tick.cleanup_morph_provider();
                return glib::ControlFlow::Break;
            }

            let elapsed_ms = now.saturating_duration_since(start).as_secs_f64() * 1000.0;
            let linear_t = (elapsed_ms / MORPH_DURATION_MS).clamp(0.0, 1.0);
            if elapsed_ms >= MORPH_DURATION_MS {
                tokens::set_palette(to_pal);
                ctrl_tick.redraw_palettes();
                ctrl_tick.cleanup_morph_provider();
                return glib::ControlFlow::Break;
            }

            let should_step = last_step_at
                .get()
                .is_none_or(|prev| now.saturating_duration_since(prev) >= MORPH_FRAME_INTERVAL);
            if should_step {
                last_step_at.set(Some(now));
                let eased = morph_progress(elapsed_ms);
                tokens::set_palette(tokens::Palette::lerp(&from_pal, &to_pal, eased));
                ctrl_tick.redraw_palettes();
                morph_provider.load_from_string(&morph_frame_css(&from_pal, &to_pal, linear_t));
            }

            glib::ControlFlow::Continue
        });
    }

    /// Synchronize the header shimmer tick loop with window active/visible state.
    pub fn sync_loop_state(&self) {
        let should_run = !self.0.closed.get()
            && self.0.effects_active.get()
            && tokens::motion::is_animations_enabled()
            && self.0.window.is_active()
            && self.0.window.is_visible();

        let now = Instant::now();
        if should_run {
            self.start_shimmer_loop(now);
        } else {
            self.stop_loops(now);
        }
    }

    fn stop_loops(&self, now: Instant) {
        self.0.shimmer_clock.borrow_mut().pause(now);
        self.0.shimmer_running.set(false);
        self.0.shimmer_tick_running.set(false);
        self.0
            .shimmer_gen
            .set(self.0.shimmer_gen.get().wrapping_add(1));
        self.0.sleep_gen.set(self.0.sleep_gen.get().wrapping_add(1));
        if self.0.closed.get()
            || !self.0.window.is_visible()
            || !tokens::motion::is_animations_enabled()
        {
            self.0.flash_start.set(None);
        }
        if !tokens::motion::is_animations_enabled() && self.0.shimmer_was_drawing.replace(false) {
            self.0.shimmer_area.queue_draw();
        }
    }

    fn start_shimmer_loop(&self, now: Instant) {
        self.0.shimmer_clock.borrow_mut().resume(now);
        self.0.shimmer_running.set(true);
        if self.0.shimmer_tick_running.replace(true) {
            return;
        }

        let my_gen = self.0.shimmer_gen.get().wrapping_add(1);
        self.0.shimmer_gen.set(my_gen);
        self.0.sleep_gen.set(self.0.sleep_gen.get().wrapping_add(1));

        let ctrl_weak = self.downgrade();

        self.0.shimmer_area.add_tick_callback(move |area, _| {
            let now = Instant::now();
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let inner = &ctrl.0;
            let alive = my_gen == inner.shimmer_gen.get()
                && !inner.closed.get()
                && inner.effects_active.get()
                && tokens::motion::is_animations_enabled()
                && inner.window.is_active()
                && inner.window.is_visible();

            if !alive {
                inner.shimmer_clock.borrow_mut().pause(now);
                if inner.closed.get()
                    || !tokens::motion::is_animations_enabled()
                    || !inner.window.is_visible()
                {
                    inner.flash_start.set(None);
                }
                if my_gen == inner.shimmer_gen.get() {
                    inner.shimmer_running.set(false);
                    inner.shimmer_tick_running.set(false);
                }
                if !tokens::motion::is_animations_enabled()
                    && inner.shimmer_was_drawing.replace(false)
                {
                    area.queue_draw();
                }
                return glib::ControlFlow::Break;
            }

            let should_step = inner.shimmer_clock.borrow_mut().tick(now);
            let mut in_idle_gap = false;
            if should_step {
                let phase = inner.shimmer_clock.borrow().phase_secs();
                let periodic_active = compute_shimmer_frame(phase).is_some();
                let flash_active = match inner.flash_start.get() {
                    Some(start) => {
                        if now.saturating_duration_since(start).as_secs_f64() * 1000.0
                            <= HEADER_FLASH_DURATION_MS
                        {
                            true
                        } else {
                            inner.flash_start.set(None);
                            true
                        }
                    }
                    None => false,
                };
                if periodic_active || flash_active {
                    inner.shimmer_was_drawing.set(true);
                    area.queue_draw();
                } else {
                    if inner.shimmer_was_drawing.replace(false) {
                        area.queue_draw();
                    }
                    let cycle_pos = phase.max(0.0).rem_euclid(SHIMMER_PERIOD_SECS);
                    let rem_secs = SHIMMER_PERIOD_SECS - cycle_pos;
                    if rem_secs > 0.05 {
                        in_idle_gap = true;
                        inner.shimmer_tick_running.set(false);
                        let sleep_gen = inner.sleep_gen.get().wrapping_add(1);
                        inner.sleep_gen.set(sleep_gen);
                        let sleep_ms = ((rem_secs * 1000.0) - 10.0).max(10.0) as u64;
                        let wake_weak = ctrl.downgrade();
                        glib::timeout_add_local_once(Duration::from_millis(sleep_ms), move || {
                            if let Some(c) = wake_weak.upgrade() {
                                if c.0.shimmer_gen.get() == my_gen
                                    && c.0.sleep_gen.get() == sleep_gen
                                    && c.0.shimmer_running.get()
                                    && !c.0.closed.get()
                                    && c.0.effects_active.get()
                                    && tokens::motion::is_animations_enabled()
                                    && c.0.window.is_active()
                                    && c.0.window.is_visible()
                                {
                                    c.start_shimmer_loop(Instant::now());
                                }
                            }
                        });
                    }
                }
            }
            if in_idle_gap {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_morph_progress_and_frame_css() {
        assert_eq!(morph_progress(0.0), 0.0);
        assert_eq!(morph_progress(-50.0), 0.0);
        assert_eq!(morph_progress(f64::NAN), 0.0);
        assert_eq!(morph_progress(MORPH_DURATION_MS), 1.0);
        assert_eq!(morph_progress(MORPH_DURATION_MS * 2.0), 1.0);
        let mid = morph_progress(MORPH_DURATION_MS * 0.5);
        assert!((mid - 0.875).abs() < 1e-6);

        let css_start = morph_frame_css(&tokens::Palette::DEFAULT, &tokens::Palette::STAGE, 0.0);
        assert!(css_start.contains("#0A0D10"));
        assert!(css_start.contains("#4FD1C5"));

        let css_mid = morph_frame_css(&tokens::Palette::DEFAULT, &tokens::Palette::STAGE, 0.5);
        assert!(!css_mid.contains("#0A0D10"));
        assert!(!css_mid.contains("#F4F9FD"));

        let css_end = morph_frame_css(&tokens::Palette::DEFAULT, &tokens::Palette::STAGE, 1.0);
        assert!(css_end.contains("#F4F9FD"));
        assert!(css_end.contains("#2E6DB4"));
    }

    #[test]
    fn test_animation_clock_frame_skip_and_pause_resume() {
        let mut clock = AnimationClock::new(Duration::from_millis(16));
        let t0 = Instant::now();

        assert!(clock.is_paused());
        assert!(!clock.tick(t0));

        clock.resume(t0);
        assert!(!clock.is_paused());
        assert!(clock.tick(t0));
        assert!(!clock.tick(t0 + Duration::from_millis(5)));
        assert!(clock.tick(t0 + Duration::from_millis(16)));

        let paused_at = t0 + Duration::from_millis(20);
        clock.pause(paused_at);
        let phase_while_paused = clock.phase_secs();
        assert!(!clock.tick(paused_at + Duration::from_secs(5)));
        assert!((clock.phase_secs() - phase_while_paused).abs() < 1e-9);

        clock.resume(paused_at + Duration::from_secs(5));
        assert!(clock.tick(paused_at + Duration::from_secs(5)));
    }

    #[test]
    fn test_shimmer_period_and_alpha_cap() {
        assert!(compute_shimmer_frame(0.0).is_none());

        let active = compute_shimmer_frame(0.6).expect("Shimmer must be active at 0.6s");
        assert!(active.peak_alpha <= SHIMMER_MAX_ALPHA);
        assert!(active.peak_alpha > 0.10);
        assert!(active.center_frac > 0.0 && active.center_frac < 1.2);

        assert!(compute_shimmer_frame(2.0).is_none());
        assert!(compute_shimmer_frame(7.5).is_none());

        let repeated = compute_shimmer_frame(8.6).expect("Shimmer must repeat at 8.6s");
        assert!((repeated.center_frac - active.center_frac).abs() < 1e-6);
        assert!((repeated.peak_alpha - active.peak_alpha).abs() < 1e-6);
    }

    #[test]
    fn test_cairo_draws_shimmer_safely() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 200).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let stage = tokens::Palette::STAGE;

        draw_header_shimmer(&cr, 320.0, 2.0, 0.5, &stage);
        draw_header_shimmer(&cr, 0.0, 0.0, 0.5, &stage);
        draw_header_shimmer(&cr, 320.0, 0.0, 0.5, &stage);
        draw_header_flash(&cr, 320.0, 2.0, 0.3, &stage);
        draw_header_flash(&cr, 0.0, 0.0, 0.3, &stage);
        surface.flush();
    }

    #[test]
    fn test_header_flash_bounds() {
        assert!(compute_header_flash_frame(-0.1).is_none());
        let flash_mid =
            compute_header_flash_frame(0.3).expect("Header flash must be active at 300 ms");
        assert!(flash_mid.peak_alpha > 0.5 && flash_mid.peak_alpha <= 0.6);
        assert!(compute_header_flash_frame(0.65).is_none());
    }
}
