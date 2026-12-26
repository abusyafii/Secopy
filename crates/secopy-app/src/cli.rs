// SPDX-License-Identifier: GPL-3.0-or-later

use clap::{Parser, Subcommand};
use secopy_ipc::IpcCommand;

#[derive(Debug, Parser)]
#[command(
    name = "secopy",
    version,
    about = "Secopy — Fast, secure, keyboard-first clipboard manager"
)]
pub struct Cli {
    /// Start the daemon hidden in the system tray without opening the main window.
    #[arg(long)]
    pub start_hidden: bool,

    #[command(subcommand)]
    pub command: Option<CliCommand>,
}

#[derive(Debug, Subcommand, Clone, Copy)]
pub enum CliCommand {
    /// Toggle visibility of the Secopy window
    Toggle,
    /// Show the Secopy window
    Show,
    /// Hide the Secopy window to system tray
    Hide,
    /// Pause clipboard monitoring
    Pause,
    /// Resume clipboard monitoring
    Resume,
    /// Quit the running Secopy daemon
    Quit,
}

impl From<CliCommand> for IpcCommand {
    fn from(value: CliCommand) -> Self {
        match value {
            CliCommand::Toggle => Self::Toggle,
            CliCommand::Show => Self::Show,
            CliCommand::Hide => Self::Hide,
            CliCommand::Pause => Self::Pause,
            CliCommand::Resume => Self::Resume,
            CliCommand::Quit => Self::Quit,
        }
    }
}
