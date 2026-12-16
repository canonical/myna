use gtk::glib;
use gtk4 as gtk;

#[cfg(not(feature = "confined"))]
fn main() -> glib::ExitCode {
    use myna_config::apply_plan::PlanKind;
    use myna_config::{parse_args, Command, USAGE};

    let mut raw_args = std::env::args();
    let _program = raw_args.next();
    let args: Vec<String> = raw_args.collect();

    myna_config::init_i18n();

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
            myna_config::apply_plan::run_plan(PlanKind::Apply, &plan).code() as u8,
        ),
        Ok(Command::SetUp(plan)) => glib::ExitCode::from(
            myna_config::apply_plan::run_plan(PlanKind::SetUp, &plan).code() as u8,
        ),
        Err(message) => {
            eprintln!("{message}");
            glib::ExitCode::FAILURE
        }
    }
}

/// The confined build: the same binary, but a composition root that cannot
/// reach snapd or pkexec, and the app id the snap's D-Bus slot names.
#[cfg(feature = "confined")]
fn main() -> glib::ExitCode {
    let mut raw_args = std::env::args();
    let _program = raw_args.next();
    let args: Vec<String> = raw_args.collect();

    myna_config::init_i18n();
    myna_config::confined::main(args)
}
