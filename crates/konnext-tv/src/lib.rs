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
pub const fn tv_app_name() -> &'static str {
    "Konnext TV"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tv_slint_shell_instantiates_and_updates_status() {
        i_slint_backend_testing::init_no_event_loop();
        let win = KonnextTvWindow::new().expect("create KonnextTvWindow");
        assert_eq!(win.get_status_text().as_str(), "Konnext TV");
        win.set_status_text("D-pad Ready".into());
        assert_eq!(win.get_status_text().as_str(), "D-pad Ready");
        assert_eq!(tv_app_name(), "Konnext TV");
    }
}
