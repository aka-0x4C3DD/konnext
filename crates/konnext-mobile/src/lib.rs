pub mod diagnostics;
pub mod i18n;
pub mod model;
pub mod qr;
pub mod snapshot;
pub mod theme;

#[allow(clippy::all, clippy::pedantic)]
mod generated {
    slint::include_modules!();
}

pub use generated::*;

#[must_use]
pub const fn mobile_app_name() -> &'static str {
    "Konnext"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_slint_shell_instantiates_and_updates_status() {
        i_slint_backend_testing::init_no_event_loop();
        let win = KonnextMobileWindow::new().expect("create KonnextMobileWindow");
        assert_eq!(win.get_status_text().as_str(), "Konnext Mobile");
        win.set_status_text("Ready".into());
        assert_eq!(win.get_status_text().as_str(), "Ready");
        assert_eq!(mobile_app_name(), "Konnext");
    }
}
