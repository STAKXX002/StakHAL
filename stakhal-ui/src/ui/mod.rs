pub mod launch_overlay;
pub mod main_panel;
pub mod nucleo_pinout;
pub mod serial_monitor;
pub mod setup_build_flash;
pub mod setup_diagram;
pub mod setup_project;
pub mod setup_serial;
pub mod skin_overlay;
pub mod state_diagram;
pub mod tokens;
pub mod verify_stroke;

/// Load CSS rules into a provider using the GTK 4.6-compatible API.
// removed when features are lowered to the 22.04 baseline
#[allow(deprecated)]
pub fn load_css(provider: &gtk4::CssProvider, css: &str) {
    provider.load_from_data(css);
}
