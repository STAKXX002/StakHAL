use gtk4::gdk;

/// Ensure GTK display initialization succeeds, or fail loudly when `STAKHAL_REQUIRE_DISPLAY=1`.
#[allow(dead_code)]
pub fn require_display(test_name: &str) -> Option<gdk::Display> {
    let require = std::env::var("STAKHAL_REQUIRE_DISPLAY").as_deref() == Ok("1");

    if let Err(err) = gtk4::init() {
        let msg = format!("{test_name}: GTK display not available ({err})");
        if require {
            panic!("STAKHAL_REQUIRE_DISPLAY=1: {msg}");
        }
        eprintln!("skipping {msg}");
        return None;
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
