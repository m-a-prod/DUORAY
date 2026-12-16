//! Extend the content under the Mac title bar. AppKit still owns the frame,
//! traffic lights, toolbar, window dragging and full-screen transitions.
use crate::{AppWindow, Theme};
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::window::{Theme as WindowTheme, Window};

unsafe extern "C" {
    fn duoray_has_glass() -> bool;
    fn duoray_style_window(view: *mut std::ffi::c_void, width: f64, inset: f64, title: f64, bg: u32) -> bool;
}

pub fn select_backend() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attrs| {
            attrs.with_fullsize_content_view(true).with_titlebar_transparent(true).with_title_hidden(true)
        })
        .select()
}

pub fn install(ui: &AppWindow) {
    ui.set_mac_frame(true);
    // The software renderer cannot composite an AppKit material below its pixels.
    let software = std::env::var("SLINT_BACKEND").is_ok_and(|s| s.to_lowercase().contains("software"));
    // SAFETY: this is a runtime availability check with no arguments.
    ui.set_mac_glass_available(!software && unsafe { duoray_has_glass() });
    let weak = ui.as_weak();
    ui.on_mac_layout_changed(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|window| update(&ui, window));
        }
    });
}

pub fn shown(ui: &AppWindow) {
    // At startup the native window is created only once the event loop runs.
    // The tray can also bring back a newly created window.
    let weak = ui.as_weak();
    let _ = slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        if let Ok(window) = ui.window().winit_window().await {
            update(&ui, &window);
        }
    });
}

fn update(ui: &AppWindow, window: &Window) {
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(raw) = handle.as_raw() else { return };
    window.set_theme(match ui.get_theme_mode() {
        1 => Some(WindowTheme::Dark),
        2 => Some(WindowTheme::Light),
        _ => None,
    });
    let scale = f64::from(ui.window().scale_factor()) / window.scale_factor();
    let width = f64::from(ui.get_mac_sidebar_width()) * scale;
    let inset = f64::from(ui.get_mac_inset()) * scale;
    let title = f64::from(ui.get_mac_title_height()) * scale;
    let bg = ui.global::<Theme>().get_bg().color().as_argb_encoded();
    // SAFETY: this is winit's live NSView, borrowed on the UI thread for this call only.
    let styled = unsafe { duoray_style_window(raw.ns_view.as_ptr(), width, inset, title, bg) };
    if !styled && ui.get_mac_glass_available() {
        ui.set_mac_glass_available(false);
    }
}
