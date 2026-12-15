//! Runs the HUD while the dictation daemon is up; see `hud_host`.

fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(u8::try_from(myna_config::hud_host::run::run()).unwrap_or(1))
}
