//! What the active runtime lets Settings offer, read where a surface is built.
//!
//! One runtime serves a window, so the profile is set once when the window
//! is composed and every surface asks it, rather than each builder taking
//! a flag. Unset, a runtime does everything.

use std::cell::Cell;

use gtk4 as gtk;
use gtk4::prelude::*;

use myna_control::runtime::RuntimeCapabilities;

thread_local! {
    static PROFILE: Cell<RuntimeCapabilities> = const { Cell::new(RuntimeCapabilities::ALL) };
}

/// Take `capabilities` as what the surfaces built from now on may offer.
pub fn set(capabilities: RuntimeCapabilities) {
    PROFILE.set(capabilities);
}

/// Install and Remove controls, and the downloads they start.
pub fn can_install_providers() -> bool {
    PROFILE.get().can_install_providers
}

/// Model Settings' editable rows.
pub fn can_configure_backends() -> bool {
    PROFILE.get().can_configure_backends
}

/// Choosing which model the daemon runs on.
pub fn can_switch_connections() -> bool {
    PROFILE.get().can_switch_connections
}

/// Settings and the daemon update apart, so Diagnostics names both builds.
pub fn has_version_skew() -> bool {
    PROFILE.get().has_version_skew
}

/// What stands where an Install button would, for a runtime that installs
/// nothing.
pub fn not_installed() -> gtk::Label {
    let label = gtk::Label::new(Some(&gettextrs::gettext("Not installed")));
    label.add_css_class("dim-label");
    label.set_valign(gtk::Align::Center);
    label.set_wrap(true);
    label
}

/// Take `capabilities` until the guard drops, for a test on the one thread
/// GTK tests share.
#[cfg(test)]
pub fn scoped(capabilities: RuntimeCapabilities) -> impl Drop {
    struct Restore(RuntimeCapabilities);
    impl Drop for Restore {
        fn drop(&mut self) {
            set(self.0);
        }
    }
    let before = PROFILE.get();
    set(capabilities);
    Restore(before)
}
