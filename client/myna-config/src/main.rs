use gtk::glib;
use gtk4 as gtk;

use myna_config::{Command, USAGE, parse_args};
use myna_control::adapters::snap::apply_plan::PlanKind;

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI entrypoint prints --help, --version, and argument errors"
)]
fn main() -> glib::ExitCode {
    let mut raw_args = std::env::args();
    let _program = raw_args.next();
    let mut args: Vec<String> = raw_args.collect();

    myna_config::init_i18n();
    myna_config::gtk_complaints::install();

    match myna_config::take_runtime(&mut args) {
        Ok(Some(kind)) => myna_control::adapters::choose(kind),
        Ok(None) => {}
        Err(message) => {
            eprintln!("{message}");
            return glib::ExitCode::FAILURE;
        }
    }

    match parse_args(args) {
        Ok(Command::Launch) => myna_config::app::run(),
        Ok(Command::Open(files)) => myna_config::app::run_with(&files),
        Ok(Command::PrintHelp) => {
            println!("{USAGE}");
            glib::ExitCode::SUCCESS
        }
        Ok(Command::PrintVersion) => {
            println!("myna-config {}", env!("MYNA_VERSION"));
            glib::ExitCode::SUCCESS
        }
        Ok(Command::ApplyPlan(plan)) => glib::ExitCode::from(
            u8::try_from(
                myna_control::adapters::snap::apply_plan::run_plan(PlanKind::Apply, &plan).code(),
            )
            .unwrap_or(1),
        ),
        Ok(Command::SetUp(plan)) => glib::ExitCode::from(
            u8::try_from(
                myna_control::adapters::snap::apply_plan::run_plan(PlanKind::SetUp, &plan).code(),
            )
            .unwrap_or(1),
        ),
        Err(message) => {
            eprintln!("{message}");
            glib::ExitCode::FAILURE
        }
    }
}
