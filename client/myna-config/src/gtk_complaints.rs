//! A GTK, GDK or `GLib` critical or warning, with the stack that raised it.
//!
//! The libraries print only what was wrong, never who asked, so a critical
//! that shows up once in a few hundred runs of a suite cannot be traced to
//! the widget behind it. This handler prints the same line the default one
//! does, which the suites grep for, then the backtrace of the call that
//! made the complaint.

use std::io::Write as _;

use gtk::glib;
use gtk4 as gtk;

/// The domains whose complaints carry a backtrace.
const DOMAINS: [&str; 5] = ["Gdk", "Gtk", "GLib", "GLib-GObject", "Adwaita"];

/// The line `GLib`'s default handler prints for `message`: the program, the
/// process, the domain and level, the time to the millisecond, the message.
fn complaint_line(
    program: &str,
    pid: u32,
    domain: &str,
    level: &str,
    time: &str,
    message: &str,
) -> String {
    format!("\n({program}:{pid}): {domain}-{level} **: {time}: {message}")
}

fn level_name(level: glib::LogLevel) -> &'static str {
    match level {
        glib::LogLevel::Critical => "CRITICAL",
        glib::LogLevel::Error
        | glib::LogLevel::Warning
        | glib::LogLevel::Message
        | glib::LogLevel::Info
        | glib::LogLevel::Debug => "WARNING",
    }
}

fn report(domain: Option<&str>, level: glib::LogLevel, message: &str) {
    let text = complaint(domain, level, message);
    if let Err(error) = std::io::stderr().lock().write_all(text.as_bytes()) {
        glib::g_debug!("myna-config", "stderr is gone: {error}");
    }
}

/// What `report` prints: the line, then the backtrace of the complaint.
fn complaint(domain: Option<&str>, level: glib::LogLevel, message: &str) -> String {
    let now = glib::DateTime::now_local().ok();
    let time = now
        .and_then(|now| {
            let clock = now.format("%T").ok()?;
            Some(format!("{clock}.{:03}", now.microsecond() / 1000))
        })
        .unwrap_or_default();
    format!(
        "{}\nbacktrace of the call that complained:\n{}\n",
        complaint_line(
            "myna-config",
            std::process::id(),
            domain.unwrap_or("GLib"),
            level_name(level),
            &time,
            message
        ),
        std::backtrace::Backtrace::force_capture()
    )
}

/// Route the complaints of the toolkit's domains through [`report`].
pub fn install() {
    for domain in DOMAINS {
        // The handler stays for the life of the process.
        let _ = glib::log_set_handler(
            Some(domain),
            glib::LogLevels::LEVEL_CRITICAL | glib::LogLevels::LEVEL_WARNING,
            false,
            false,
            report,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The e2e suites tell a clean log from a dirty one by these patterns
    /// (`app_log_clean` in e2e-tests/tools/dictation-lib.sh); a handler whose
    /// line they miss would hide every complaint, as an earlier probe did.
    #[test]
    fn the_line_is_the_one_the_suites_look_for() {
        let line = complaint_line(
            "myna-config",
            5860,
            "Gdk",
            "CRITICAL",
            "19:21:37.614",
            "gdk_monitor_get_geometry: assertion 'GDK_IS_MONITOR (monitor)' failed",
        );
        assert!(line.contains("CRITICAL"));
        assert!(
            line.trim_start()
                .starts_with("(myna-config:5860): Gdk-CRITICAL **: 19:21:37.614: "),
            "{line}"
        );
        let warning = complaint_line("myna-config", 7, "Gdk", "WARNING", "01:02:03.004", "x");
        assert!(warning.contains("-WARNING") && warning.contains("**"));
    }

    #[test]
    fn a_critical_and_a_warning_have_their_own_names() {
        assert_eq!(level_name(glib::LogLevel::Critical), "CRITICAL");
        assert_eq!(level_name(glib::LogLevel::Warning), "WARNING");
    }

    #[test]
    fn a_complaint_carries_its_line_and_a_backtrace() {
        let text = complaint(Some("Gdk"), glib::LogLevel::Critical, "boom");
        assert!(text.contains(&format!("({}:", "myna-config")));
        assert!(text.contains("Gdk-CRITICAL **: "));
        assert!(text.contains("boom"));
        assert!(text.contains("backtrace of the call that complained"));
        assert!(complaint(None, glib::LogLevel::Warning, "x").contains("GLib-WARNING"));
    }

    #[test]
    fn an_installed_handler_takes_the_domains_complaints() {
        install();
        glib::g_warning!("Gdk", "a probe warning from the test");
    }
}
