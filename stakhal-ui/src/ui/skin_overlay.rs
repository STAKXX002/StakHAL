//! Secret Stage skin unlock directional element color-wipe and header shimmer effects.
//!
//! Transitions UI widgets and Cairo canvases from `Palette::DEFAULT` to `Palette::STAGE`
//! with an individual directional left-to-right color wipe across each widget:
//! - Per-element color wipe: assigns each visible card, row, button, heading, input, and
//!   header into top-to-bottom stagger buckets (`stage-wipe-0` .. `stage-wipe-5`) and sweeps
//!   a sharp `108deg` gradient with an azure/gold leading ribbon across every element's own
//!   surface over `MORPH_DURATION_MS` (560 ms), paired with smooth `Palette::lerp` redraws
//!   for Cairo canvases and the one-shot button shine.
//! - Header shimmer: a thin strip along the header bottom edge (`height_request <= 3`,
//!   `Align::Start` positioned at the bottom edge) sweeping a gold highlight every 8 seconds
//!   at alpha `<= 0.25`, stopping its tick callback when inactive or hidden and resuming
//!   on activation.
//!
//! All effects collapse immediately (instant swap, no wipe provider, no shimmer)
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

pub const MORPH_DURATION_MS: f64 = 560.0;
pub const WAVE_BUCKET_COUNT: usize = 6;
pub const SHINE_DURATION_MS: u64 = 700;
const MORPH_FRAME_INTERVAL: Duration = Duration::from_millis(15);
const MAX_MORPH_FRAME_STEP_MS: f64 = 110.0;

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

fn ease_in_out_quad(t: f64) -> f64 {
    let tc = t.clamp(0.0, 1.0);
    if tc < 0.5 {
        2.0 * tc * tc
    } else {
        let u = -2.0 * tc + 2.0;
        1.0 - (u * u) * 0.5
    }
}

fn morph_tier_progress(linear_t: f64, delay_frac: f64, span_frac: f64) -> f64 {
    if !linear_t.is_finite() || linear_t <= delay_frac || span_frac <= 0.0 {
        return 0.0;
    }
    let u = ((linear_t - delay_frac) / span_frac).clamp(0.0, 1.0);
    ease_in_out_quad(u).clamp(0.0, 1.0)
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

fn wipe_bucket_progress(linear_t: f64, bucket: usize) -> f64 {
    let delay_frac = (bucket.min(WAVE_BUCKET_COUNT - 1) as f64) * 0.075;
    morph_tier_progress(linear_t, delay_frac, 0.60)
}

fn eval_wipe_knots(x: f64, knots: &[(f64, (f64, f64, f64)); 4]) -> (f64, f64, f64) {
    if x <= knots[0].0 {
        return knots[0].1;
    }
    for win in knots.windows(2) {
        let (x0, c0) = win[0];
        let (x1, c1) = win[1];
        if x <= x1 {
            let span = (x1 - x0).max(1e-6);
            return lerp_rgb(c0, c1, ((x - x0) / span).clamp(0.0, 1.0));
        }
    }
    knots[3].1
}

/// Build a valid, strictly monotonic CSS `linear-gradient(...)` representing a left-to-right
/// color wipe across an individual widget at eased element progress `p in [0.0, 1.0]`.
pub fn build_wipe_gradient_css(
    angle_deg: i32,
    p: f64,
    from_rgb: (f64, f64, f64),
    to_rgb: (f64, f64, f64),
    aura_rgb: (f64, f64, f64),
    glint_rgb: (f64, f64, f64),
) -> String {
    let pc = if p.is_finite() {
        p.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if pc <= 0.0 {
        let hex = rgb_hex(from_rgb);
        return format!("linear-gradient({angle_deg}deg, {hex} 0%, {hex} 100%)");
    }
    if pc >= 1.0 {
        let hex = rgb_hex(to_rgb);
        return format!("linear-gradient({angle_deg}deg, {hex} 0%, {hex} 100%)");
    }

    let edge = -0.14 + 1.28 * pc;
    let trail_col = lerp_rgb(to_rgb, aura_rgb, 0.72);
    let knots = [
        (edge - 0.11, to_rgb),
        (edge - 0.03, trail_col),
        (edge, glint_rgb),
        (edge + 0.06, from_rgb),
    ];

    let mut stops: Vec<(f64, (f64, f64, f64))> = Vec::with_capacity(6);
    stops.push((0.0, eval_wipe_knots(0.0, &knots)));
    for &(kx, kcol) in &knots {
        if kx > 0.0005 && kx < 0.9995 {
            if let Some(&(prev_x, _)) = stops.last() {
                if kx - prev_x > 0.0005 {
                    stops.push((kx, kcol));
                }
            }
        }
    }
    stops.push((1.0, eval_wipe_knots(1.0, &knots)));

    let mut out = format!("linear-gradient({angle_deg}deg");
    for (pos, col) in stops {
        out.push_str(&format!(", {} {:.2}%", rgb_hex(col), pos * 100.0));
    }
    out.push(')');
    out
}

/// Map a normalized vertical widget position `y_frac in [0.0, 1.0]` to a wave bucket `0..6`.
pub fn wave_bucket_for_y(y_frac: f64) -> usize {
    if !y_frac.is_finite() || y_frac <= 0.0 {
        return 0;
    }
    let idx = (y_frac.clamp(0.0, 1.0) * (WAVE_BUCKET_COUNT - 1) as f64).round() as usize;
    idx.min(WAVE_BUCKET_COUNT - 1)
}

fn wipe_bucket_class(bucket: usize) -> &'static str {
    match bucket.min(WAVE_BUCKET_COUNT - 1) {
        0 => "stage-wipe-0",
        1 => "stage-wipe-1",
        2 => "stage-wipe-2",
        3 => "stage-wipe-3",
        4 => "stage-wipe-4",
        _ => "stage-wipe-5",
    }
}

fn collect_wipe_targets_recursive(
    root: &gtk4::Widget,
    window: &adw::ApplicationWindow,
    win_h: f64,
    out: &mut Vec<(gtk4::Widget, usize)>,
) {
    if !root.is_visible() || !root.is_mapped() {
        return;
    }

    let is_target = root.is::<adw::HeaderBar>()
        || root.is::<gtk4::HeaderBar>()
        || root.is::<gtk4::ListBoxRow>()
        || root.is::<gtk4::Button>()
        || root.is::<gtk4::Entry>()
        || root.is::<gtk4::DropDown>()
        || root.is::<gtk4::Frame>()
        || root.has_css_class("card")
        || root.has_css_class("boxed-list")
        || root.has_css_class("title-3")
        || root.has_css_class("title-4");

    if is_target {
        let y_frac = root
            .compute_bounds(window)
            .map(|b| (b.y() as f64 / win_h).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        out.push((root.clone(), wave_bucket_for_y(y_frac)));
    }

    let mut child = root.first_child();
    while let Some(c) = child {
        collect_wipe_targets_recursive(&c, window, win_h, out);
        child = c.next_sibling();
    }
}

/// Generate user-priority CSS rules driving an individual diagonal color wipe across `window`,
/// `headerbar`, and each staggered `stage-wipe-0..5` widget bucket at `linear_t in [0.0, 1.0]`.
pub fn morph_frame_css(from: &tokens::Palette, to: &tokens::Palette, linear_t: f64) -> String {
    let tc = if linear_t.is_finite() {
        linear_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let t_win = morph_tier_progress(tc, 0.0, 0.72);
    let t_hdr = morph_tier_progress(tc, 0.0, 0.68);

    let azure = to.azure.rgb();
    let gold_light = to.gold_light.rgb();
    let glint_bright = lerp_rgb(gold_light, (1.0, 1.0, 1.0), 0.35);

    let stage_bottom = lerp_rgb(to.bg_void.rgb(), to.azure.rgb(), 0.28);
    let stage_win_mid = lerp_rgb(to.bg_panel.rgb(), stage_bottom, 0.55);
    let win_wipe = build_wipe_gradient_css(
        132,
        t_win,
        from.bg_void.rgb(),
        stage_win_mid,
        azure,
        gold_light,
    );
    let win_bg = rgb_hex(lerp_rgb(from.bg_void.rgb(), to.bg_void.rgb(), t_win));
    let win_fg = rgb_hex(lerp_rgb(
        from.text_primary.rgb(),
        to.text_primary.rgb(),
        t_win,
    ));

    let hdr_wipe = build_wipe_gradient_css(
        108,
        t_hdr,
        from.header.rgb(),
        to.header.rgb(),
        azure,
        gold_light,
    );
    let hdr_fg = rgb_hex(lerp_rgb(from.header_fg.rgb(), to.header_fg.rgb(), t_hdr));
    let hdr_border = rgb_hex(lerp_rgb(from.border_hair.rgb(), to.gold.rgb(), t_hdr));

    let mut css = format!(
        r#"
window, dialog {{
    background-color: {win_bg};
    background-image: {win_wipe};
    color: {win_fg};
}}
headerbar,
headerbar > windowhandle,
headerbar > windowhandle > box {{
    background-color: transparent;
    background-image: {hdr_wipe};
    color: {hdr_fg};
    border-bottom-color: {hdr_border};
}}
headerbar * {{
    color: {hdr_fg};
}}
"#
    );

    for bucket in 0..WAVE_BUCKET_COUNT {
        let p = wipe_bucket_progress(tc, bucket);
        let cls = wipe_bucket_class(bucket);
        let text_p = morph_tier_progress(p, 0.18, 0.55);

        let panel_wipe = build_wipe_gradient_css(
            108,
            p,
            from.bg_panel.rgb(),
            to.bg_panel.rgb(),
            azure,
            gold_light,
        );
        let cta_wipe = build_wipe_gradient_css(
            108,
            p,
            from.accent.rgb(),
            to.accent.rgb(),
            azure,
            glint_bright,
        );
        let title_wash_end = lerp_rgb(to.bg_void.rgb(), to.sky.rgb(), 0.45);
        let title_wipe = build_wipe_gradient_css(
            105,
            p,
            from.bg_void.rgb(),
            title_wash_end,
            azure,
            gold_light,
        );

        let fg = rgb_hex(lerp_rgb(
            from.text_primary.rgb(),
            to.text_primary.rgb(),
            text_p,
        ));
        let muted = rgb_hex(lerp_rgb(from.text_muted.rgb(), to.text_muted.rgb(), text_p));
        let cta_fg = rgb_hex(lerp_rgb(from.bg_void.rgb(), to.bg_void.rgb(), text_p));
        let card_border = rgb_hex(lerp_rgb(from.border_hair.rgb(), to.sky.rgb(), p));
        let ctrl_border = rgb_hex(lerp_rgb(from.border_hair.rgb(), to.border_hair.rgb(), p));
        let top_glow = rgba_css(azure, p);
        let shadow_sm = rgba_css(to.text_primary.rgb(), 0.08 * p);
        let shadow_lg = rgba_css(azure, 0.18 * p);
        let title_bar = rgba_css(to.gold.rgb(), p);

        css.push_str(&format!(
            r#"
.card.{cls},
box.card.{cls},
list.boxed-list.{cls},
frame.{cls},
scrolledwindow.card.{cls} {{
    background-image: {panel_wipe};
    background-color: transparent;
    border-color: {card_border};
    box-shadow: inset 0 2px 0 {top_glow},
                0 1px 2px {shadow_sm},
                0 8px 20px {shadow_lg};
}}
.{cls} > list,
.{cls} > listview,
row.{cls},
listboxrow.{cls},
actionrow.{cls},
row.stagger-reveal-row.{cls} {{
    background-image: {panel_wipe};
    background-color: transparent;
    color: {fg};
    border-bottom-color: {ctrl_border};
}}
.title-3.{cls},
.title-4.{cls} {{
    color: {fg};
    background-image: {title_wipe};
    box-shadow: inset 3px 0 0 {title_bar};
}}
.{cls} label {{
    color: {fg};
}}
.{cls} .dim-label,
.{cls} .subtitle {{
    color: {muted};
}}
button.stakhal-btn.{cls} {{
    background-image: {panel_wipe};
    background-color: transparent;
    border-color: {card_border};
    color: {fg};
}}
button.stakhal-btn.{cls} label {{
    color: {fg};
}}
button.stakhal-btn.suggested-action.{cls} {{
    background-image: {cta_wipe};
    background-color: transparent;
    border-color: {card_border};
    color: {cta_fg};
}}
button.stakhal-btn.suggested-action.{cls} label {{
    color: {cta_fg};
}}
entry.{cls},
dropdown.{cls} button {{
    background-image: {panel_wipe};
    background-color: transparent;
    color: {fg};
    border-color: {card_border};
}}
entry.{cls} text {{
    background-color: transparent;
    color: {fg};
}}
"#
        ));
    }

    css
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
    wipe_targets: RefCell<Vec<(glib::WeakRef<gtk4::Widget>, &'static str)>>,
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
            wipe_targets: RefCell::new(Vec::new()),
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
        for (weak, cls) in self.0.wipe_targets.borrow_mut().drain(..) {
            if let Some(w) = weak.upgrade() {
                w.remove_css_class(cls);
            }
        }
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

        // Swipe every element left-to-right across vertical stagger buckets (`stage-wipe-0..5`)
        // paired with Cairo `Palette::lerp` redraws over 400 ms (zero screenshot capture).
        let from_pal = tokens::Palette::DEFAULT;
        let to_pal = tokens::Palette::STAGE;

        let win_h = (self.0.window.height().max(1)) as f64;
        let mut raw_targets = Vec::new();
        collect_wipe_targets_recursive(
            self.0.window.upcast_ref(),
            &self.0.window,
            win_h,
            &mut raw_targets,
        );
        {
            let mut stored = self.0.wipe_targets.borrow_mut();
            for (widget, bucket) in raw_targets {
                let cls = wipe_bucket_class(bucket);
                widget.add_css_class(cls);
                stored.push((widget.downgrade(), cls));
            }
        }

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

        let prev_tick_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let last_step_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let elapsed_accum_ms: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));
        let ctrl_tick = self.clone();
        self.0.window.add_tick_callback(move |_, _| {
            let now = Instant::now();
            let dt_ms = match prev_tick_at.get() {
                Some(prev) => now
                    .saturating_duration_since(prev)
                    .as_secs_f64()
                    .mul_add(1000.0, 0.0)
                    .min(MAX_MORPH_FRAME_STEP_MS),
                None => 0.0,
            };
            prev_tick_at.set(Some(now));

            if ctrl_tick.0.closed.get() || !tokens::motion::is_animations_enabled() {
                tokens::set_palette(to_pal);
                ctrl_tick.redraw_palettes();
                ctrl_tick.cleanup_morph_provider();
                return glib::ControlFlow::Break;
            }

            let elapsed_ms = elapsed_accum_ms.get() + dt_ms;
            elapsed_accum_ms.set(elapsed_ms);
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
                let canvas_t = morph_tier_progress(linear_t, 0.04, 0.90);
                tokens::set_palette(tokens::Palette::lerp(&from_pal, &to_pal, canvas_t));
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
    fn test_wipe_gradient_and_bucket_css() {
        assert_eq!(morph_progress(0.0), 0.0);
        assert_eq!(morph_progress(-50.0), 0.0);
        assert_eq!(morph_progress(f64::NAN), 0.0);
        assert_eq!(morph_progress(MORPH_DURATION_MS), 1.0);
        assert_eq!(morph_progress(MORPH_DURATION_MS * 2.0), 1.0);
        let mid = morph_progress(MORPH_DURATION_MS * 0.5);
        assert!((mid - 0.875).abs() < 1e-6);

        // Wave buckets map [0.0, 1.0] into 0..6 cleanly
        assert_eq!(wave_bucket_for_y(-0.5), 0);
        assert_eq!(wave_bucket_for_y(f64::NAN), 0);
        assert_eq!(wave_bucket_for_y(0.0), 0);
        assert_eq!(wave_bucket_for_y(1.0), WAVE_BUCKET_COUNT - 1);
        assert_eq!(wave_bucket_for_y(2.0), WAVE_BUCKET_COUNT - 1);

        // Gradient stops stay strictly monotonic and valid across 0..=1
        let def = tokens::Palette::DEFAULT;
        let stg = tokens::Palette::STAGE;
        let grad_start = build_wipe_gradient_css(
            108,
            0.0,
            def.bg_panel.rgb(),
            stg.bg_panel.rgb(),
            stg.azure.rgb(),
            stg.gold_light.rgb(),
        );
        assert!(grad_start.contains("#14181C 0%"));
        assert!(grad_start.contains("#14181C 100%"));

        let grad_mid = build_wipe_gradient_css(
            108,
            0.5,
            def.bg_panel.rgb(),
            stg.bg_panel.rgb(),
            stg.azure.rgb(),
            stg.gold_light.rgb(),
        );
        assert!(grad_mid.contains("#FFFFFF 0.00%"));
        assert!(grad_mid.contains("#F5E3A8"));
        assert!(grad_mid.contains("#14181C 100.00%"));

        let css_start = morph_frame_css(&def, &stg, 0.0);
        assert!(css_start.contains("stage-wipe-0"));
        assert!(css_start.contains("stage-wipe-5"));
        assert!(css_start.contains("#0A0D10"));
        assert!(css_start.contains("#4FD1C5"));

        let css_end = morph_frame_css(&def, &stg, 1.0);
        assert!(css_end.contains("#FFFFFF 0%"));
        assert!(css_end.contains("#2E6DB4 0%"));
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
