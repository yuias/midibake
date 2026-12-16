mod audio;
mod cli;
mod config;
mod play;
mod render;
mod setup;

use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, Command};

// The unit tests share the SMF builder and SF2 lookup with the integration
// tests.
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

fn main() -> ExitCode {
    let cli = Cli::parse();

    let default_filter = if cli.command.common().verbose {
        "info"
    } else {
        "warn"
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
        .init();

    let result = match &cli.command {
        Command::Render(args) => render::run(args),
        Command::Play(args) => play::run(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
