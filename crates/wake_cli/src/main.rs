//! Standalone CLI. Statically linked and independent of npm and Node.

fn main() -> std::process::ExitCode {
    wake_cli::run(std::env::args_os().collect()).into()
}
