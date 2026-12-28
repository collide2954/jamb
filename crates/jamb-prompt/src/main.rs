//! The password dialog of Jamb.
//!
//! One process always runs, and receives the requests of polkit, the keyring, networks and apps. It also mounts the drives
//! that the user plugs in. It starts this program again for each dialog.

mod accounts;
mod agent;
mod bus;
mod check;
mod dialog;
mod drives;
mod exchange;
mod helper;
mod keys;
mod login;
mod mounts;
mod network;
mod notice;
mod polkit;
mod program;
mod prompter;
mod queue;
mod talk;
mod view;
mod wait;
mod wire;

use std::env;

use anyhow::{Context, Result, bail};
use rustix::process::{DumpableBehavior, set_dumpable_behavior};

/// The argument that starts a dialog.
const DIALOG: &str = "dialog";

fn main() -> Result<()> {
    // No other program of the user can read the memory of this one, and a crash writes no file with it.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .context("Could not protect the memory of the password dialog")?;
    match env::args().nth(1).as_deref() {
        None => agent::run(),
        Some(DIALOG) => dialog::run(),
        Some(argument) => bail!("The argument `{argument}` is unknown"),
    }
}
