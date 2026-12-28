use std::sync::Once;

use gtk::gio;
use gtk4 as gtk;

mod backend_page;
mod balanced_label;
pub mod capabilities;
mod chip_flow;
mod diagnostics_page;
mod error_toast;
mod install_control;
mod main_window;
mod myna_page;
pub mod narrow;
mod onboarding_components;
mod onboarding_shortcut;
mod onboarding_welcome;
mod onboarding_window;
mod operation_error_dialog;
mod speech_models;
mod status_page;

pub use backend_page::BackendPage;
pub use balanced_label::BalancedLabel;
pub use chip_flow::ChipFlow;
pub use diagnostics_page::DiagnosticsPage;
pub(crate) use error_toast::{error_toast, mark_invalid, report_toast, undo_toast};
pub use install_control::{InstallControl, installing_text};
pub use main_window::MainWindow;
pub use myna_page::MynaPage;
pub use onboarding_components::{ComponentsStatus, OnboardingComponents};
pub use onboarding_shortcut::OnboardingShortcut;
pub use onboarding_welcome::OnboardingWelcome;
pub use onboarding_window::OnboardingWindow;
pub use operation_error_dialog::OperationErrorDialog;
pub use speech_models::SpeechModels;
pub use status_page::StatusPage;

static RESOURCES: Once = Once::new();

#[expect(
    clippy::expect_used,
    reason = "embedded myna-config.gresource is compiled into the binary by build.rs"
)]
pub fn register_resources() {
    RESOURCES.call_once(|| {
        gio::resources_register_include!("myna-config.gresource")
            .expect("failed to register myna-config UI resources");
    });
}

/// The chevron at the end of a row that opens a page. Bundled: some icon
/// themes (Xubuntu's) draw `go-next-symbolic` as an arrow.
pub fn chevron() -> gtk::Image {
    gtk::Image::from_icon_name("myna-go-next-symbolic")
}

/// GTK binds to the first thread that initializes it and libtest gives every
/// test its own, so GTK tests share gtk's one test thread. Gated like the
/// probes: `ui-check` and `cov` run them under Xvfb.
#[cfg(test)]
pub(crate) fn on_gtk_thread(test: impl FnOnce() + Send + std::panic::UnwindSafe + 'static) {
    if std::env::var_os("MYNA_CONFIG_GTK_TESTS").is_none() {
        eprintln!("skipped: set MYNA_CONFIG_GTK_TESTS=1 under Xvfb");
        return;
    }
    // Settings picks its runtime from the machine's snapd and the running
    // daemon, and reads sizes from the host's snaps and cgroups: a test
    // that lets it depends on what the developer has installed.
    myna_control::adapters::choose(myna_control::runtime::RuntimeKind::Native);
    gtk::test_synced(test);
}

#[cfg(test)]
mod tests {
    use gtk4::gio;

    #[test]
    fn the_row_chevron_is_ours_whatever_the_icon_theme_draws() {
        super::on_gtk_thread(|| {
            super::register_resources();
            let image = super::chevron();
            let name = image.icon_name().expect("an icon name");
            assert_eq!(name, "myna-go-next-symbolic");
            let path = format!("/com/canonical/Myna/Config/icons/scalable/actions/{name}.svg");
            assert!(
                gio::resources_lookup_data(&path, gio::ResourceLookupFlags::NONE).is_ok(),
                "{path} is bundled"
            );
        });
    }
}
