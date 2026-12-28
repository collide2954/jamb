//! The Wayland compositor of Jamb.

mod apps;
mod backend;
mod background;
mod capture;
mod cards;
mod control;
mod cursor;
mod drag;
mod frame;
mod handlers;
mod idle;
mod input;
mod levels;
mod lock;
mod login;
mod overlay;
mod render;
mod restore;
mod scheme;
mod session;
mod settings;
mod shell;
mod state;
mod x11;

use std::env;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use tracing_subscriber::EnvFilter;

use crate::backend::Kind;

const USAGE: &str = "\
Usage: jamb-compositor [--session | --window | --headless WIDTHxHEIGHT] [--again] [-- PROGRAM ARGUMENT...]

Without an option, it opens a window inside a running desktop and a session otherwise.
With --again, it locks the session and opens the apps of the last one, which ended with a crash.
A program after -- starts as soon as the compositor accepts clients.";

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_env("JAMB_LOG")
        .unwrap_or_else(|_| EnvFilter::new("warn,jamb_compositor=info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut arguments = env::args().skip(1);
    let nested = env::var_os("WAYLAND_DISPLAY").is_some() || env::var_os("DISPLAY").is_some();
    let mut kind = if nested { Kind::Window } else { Kind::Session };
    let mut program = Vec::new();
    let mut again = false;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--session" => kind = Kind::Session,
            "--window" => kind = Kind::Window,
            "--headless" => {
                let size = arguments.next().context("--headless needs a size")?;
                kind = Kind::Headless(parse_size(&size).context("The size is not like 1920x1080")?);
            }
            "--again" => again = true,
            "--" => program = arguments.by_ref().collect(),
            "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("Unknown option {other}\n\n{USAGE}"),
        }
    }
    state::run(&kind, again, &program)
}

fn parse_size(text: &str) -> Option<(i32, i32)> {
    let (width, height) = text.split_once('x')?;
    let length = |text: &str| text.parse().ok().filter(|length| (1..=16384).contains(length));
    Some((length(width)?, length(height)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_has_two_positive_numbers() {
        assert_eq!(parse_size("1920x1080"), Some((1920, 1080)));
        for text in ["1920", "0x100", "-5x5", "axb", "1x99999"] {
            assert_eq!(parse_size(text), None, "{text}");
        }
    }
}
