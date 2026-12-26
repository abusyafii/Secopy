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

#[derive(Debug, Subcommand, Clone)]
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
    /// Lock the encrypted vault and wipe keys from memory
    Lock,
    /// Quit the running Secopy daemon
    Quit,
    /// Read clipboard history item by 0-based index (prints to stdout)
    Read {
        /// Item index (0 = latest)
        #[arg(default_value_t = 0)]
        index: usize,
        /// Optional tab name (defaults to the main Clipboard tab)
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Add text directly into clipboard history (reads stdin if text is omitted)
    Add {
        /// Text to add (or omit to read from stdin)
        text: Option<String>,
        /// Target tab name
        #[arg(short, long)]
        tab: Option<String>,
        /// Mark item as sensitive with auto-expire TTL
        #[arg(short, long)]
        sensitive: bool,
    },
    /// Copy an item by index or literal text to the OS clipboard
    Copy {
        /// Literal text to copy (omit to copy by --index)
        text: Option<String>,
        /// Item index to copy (0 = latest)
        #[arg(short, long)]
        index: Option<usize>,
        /// Source tab name when copying by index
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// List recent clipboard items
    List {
        /// Optional tab name
        #[arg(short, long)]
        tab: Option<String>,
        /// Maximum number of items to print
        #[arg(short = 'n', long, default_value_t = 15)]
        limit: usize,
    },
    /// List all tabs, or create/select a tab by name
    Tab {
        /// Optional tab name to create or select
        name: Option<String>,
        /// Create the tab as an encrypted vault tab
        #[arg(short, long)]
        encrypted: bool,
    },
}

impl CliCommand {
    pub fn into_ipc(self) -> anyhow::Result<IpcCommand> {
        Ok(match self {
            Self::Toggle => IpcCommand::Toggle,
            Self::Show => IpcCommand::Show,
            Self::Hide => IpcCommand::Hide,
            Self::Pause => IpcCommand::Pause,
            Self::Resume => IpcCommand::Resume,
            Self::Lock => IpcCommand::LockVault,
            Self::Quit => IpcCommand::Quit,
            Self::Read { index, tab } => IpcCommand::Read { index, tab },
            Self::Add {
                text,
                tab,
                sensitive,
            } => {
                let resolved = if let Some(t) = text {
                    t
                } else {
                    use std::io::Read;
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                };
                IpcCommand::Add {
                    text: resolved,
                    tab,
                    sensitive,
                }
            }
            Self::Copy { text, index, tab } => {
                let idx = if text.is_none() {
                    Some(index.unwrap_or(0))
                } else {
                    index
                };
                IpcCommand::Copy {
                    index: idx,
                    text,
                    tab,
                }
            }
            Self::List { tab, limit } => IpcCommand::List { tab, limit },
            Self::Tab { name, encrypted } => IpcCommand::Tab { name, encrypted },
        })
    }
}
