//! The `vow` command.
//!
//! Only `--version` and `help` work today. Every other command reports that it
//! is not implemented yet and exits with the usage-error code, so the
//! conformance runner sees each test fail the same way until the compiler
//! lands.

use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Exit code for a command-line usage error (see spec section 16.6).
const EXIT_USAGE: u8 = 2;

const HELP: &str = "\
vow: the Vow toolchain

Usage: vow <command> [options]

Commands:
  build     compile a program
  run       compile and run a program
  check     type check without building
  test      run test blocks
  fmt       format source files
  fix       apply safe fixes
  explain   explain a diagnostic code
  query     answer questions about a program
  help      print this message

Options:
  -V, --version   print the version
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V" | "version") => {
            println!("vow {VERSION}");
            ExitCode::SUCCESS
        }
        Some("help" | "--help" | "-h") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        None => {
            eprint!("{HELP}");
            ExitCode::from(EXIT_USAGE)
        }
        Some(cmd) => {
            eprintln!("error: `vow {cmd}` is not implemented yet");
            ExitCode::from(EXIT_USAGE)
        }
    }
}
