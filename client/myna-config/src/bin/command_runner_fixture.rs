#![expect(
    clippy::indexing_slicing,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::unwrap_used,
    reason = "test-only command-runner fixture binary"
)]

use std::io::{self, Write};
use std::time::Duration;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("--fail") => {
            println!("failure stdout");
            eprintln!("failure stderr");
            std::process::exit(23);
        }
        Some("--sleep") => std::thread::sleep(Duration::from_secs(10)),
        Some("--variable") => match std::env::var(&arguments[1]) {
            Ok(value) => println!("{value}"),
            Err(_) => println!("unset"),
        },
        Some("--invalid-stdout") => {
            io::stdout().write_all(&[0xff]).unwrap();
        }
        _ => {
            println!(
                "{}",
                std::env::var("COMMAND_RUNNER_TEST")
                    .ok()
                    .unwrap_or_default()
            );
            for argument in arguments {
                println!("{argument}");
            }
        }
    }
}
