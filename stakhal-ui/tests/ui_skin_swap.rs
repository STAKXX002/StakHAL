mod common;

use gtk4::glib;
use gtk4::prelude::*;
use stakhal_ui::{apply_skin, ui};

#[test]
fn test_skin_swap_resolved_color() {
    let Some(display) = common::require_display("test_skin_swap_resolved_color") else {
        return;
    };

    let provider = gtk4::CssProvider::new();
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    apply_skin(&provider, ui::tokens::Palette::DEFAULT);
    assert_eq!(ui::tokens::palette(), ui::tokens::Palette::DEFAULT);
    let win = gtk4::Window::new();
    win.present();
    while glib::MainContext::default().iteration(false) {}
    let color_default = win.style_context().color();

    apply_skin(&provider, ui::tokens::Palette::STAGE);
    assert_eq!(ui::tokens::palette(), ui::tokens::Palette::STAGE);
    while glib::MainContext::default().iteration(false) {}
    let color_stage = win.style_context().color();

    assert_ne!(
        color_default, color_stage,
        "Widget resolved color must change after applying Stage skin"
    );

    win.close();
    gtk4::style_context_remove_provider_for_display(&display, &provider);
    apply_skin(&provider, ui::tokens::Palette::DEFAULT);
}
