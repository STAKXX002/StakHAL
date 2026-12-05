use gtk4::gdk;
use libadwaita as adw;
use stakhal_core::ir::schema::load_project;
use stakhal_ui::state::{AppState, AppWidgets};
use stakhal_ui::ui::setup_project::apply_loaded_project;
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn test_setup_project_handles_layout_error_without_panicking() {
    if let Err(err) = gtk4::init() {
        eprintln!(
            "GTK display not available, skipping ui_layout_error test: {}",
            err
        );
        return;
    }
    if gdk::Display::default().is_none() {
        eprintln!("GDK default display not available, skipping ui_layout_error test");
        return;
    }
    let _ = adw::init();

    let temp_dir = std::env::temp_dir().join(format!(
        "stakhal_test_layout_error_ui_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(temp_dir.join("Core/Src")).unwrap();

    let ioc_path = temp_dir.join("test_proj.ioc");
    std::fs::write(&ioc_path, "Mcu.Family=STM32F4\nMcu.Name=STM32F446RETx\n").unwrap();

    let main_c_path = temp_dir.join("Core/Src/main.c");
    std::fs::write(
        &main_c_path,
        r#"/* USER CODE BEGIN PV */
typedef enum { MODE_ALPHA, MODE_BETA } AppMode;
AppMode mode;
/* USER CODE END PV */
int main(void) {
  while (1) {
    /* USER CODE BEGIN WHILE */
    switch (mode) {
      case MODE_ALPHA: mode = MODE_BETA; break;
      case MODE_BETA: mode = MODE_ALPHA; break;
    }
    /* USER CODE END WHILE */
  }
}
"#,
    )
    .unwrap();

    let project = load_project(&ioc_path, &main_c_path).expect("load synthetic project");
    assert!(
        !project.state_machines.is_empty(),
        "synthetic project must discover AppMode state machine"
    );

    let state = Rc::new(RefCell::new(AppState::default()));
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
        lbl_build_traceability: gtk4::Label::new(None),
        area_traceability_verify: gtk4::DrawingArea::new(),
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
        btn_clear_serial: gtk4::Button::new(),
        serial_log_view: gtk4::TextView::new(),
        serial_scrolled: gtk4::ScrolledWindow::new(),
        entry_command: gtk4::Entry::new(),
        btn_send_command: gtk4::Button::new(),
        box_quick_commands: gtk4::Box::new(gtk4::Orientation::Horizontal, 0),
        hil: Default::default(),
    });

    apply_loaded_project(project, &main_c_path, &state, &widgets);

    let info_text = widgets.lbl_selected_info.text();
    assert!(
        info_text.contains("ERROR:") && info_text.contains("AppMode"),
        "lbl_selected_info should surface layout error for AppMode, got: {info_text}"
    );

    let (has_layout, err_msg) = state.borrow().with_canvas_state(|c| {
        (
            c.state_diagram_layout.is_some(),
            c.state_diagram_error.clone(),
        )
    });
    assert!(!has_layout);
    assert!(
        err_msg.as_deref().is_some_and(|m| m.contains("AppMode")),
        "state_diagram_error should record AppMode error, got: {err_msg:?}"
    );

    let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 800, 600).unwrap();
    let cr = gtk4::cairo::Context::new(&surface).unwrap();
    stakhal_ui::ui::state_diagram::draw::draw_state_diagram(&cr, 800.0, 600.0, &state);
    surface.flush();

    let _ = std::fs::remove_dir_all(&temp_dir);
}
