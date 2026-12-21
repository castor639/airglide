//! `airglide`: the Linux app. `--doctor` and the remote-control flags answer before any
//! window or runtime exists, so they work headless and return at once.

#[cfg(debug_assertions)]
mod checks;
mod cli;
mod doctor;
mod ipc;
mod movie_desk;
mod runtime;
mod vault_bridge;

use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    let default = if cli.verbose {
        "warn,airglide=debug"
    } else {
        "warn,airglide=info"
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    #[cfg(debug_assertions)]
    if let Some(title) = cli.check_fixture.clone() {
        return checks::fixture::run(title);
    }
    if cli.doctor {
        return doctor::run();
    }
    if let Some(command) = cli.remote() {
        return ipc::run_client(&command);
    }
    match runtime::run(cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("airglide: {error:#}");
            ExitCode::FAILURE
        }
    }
}
