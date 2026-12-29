// SPDX-License-Identifier: GPL-3.0-or-later

use clap::{Parser, Subcommand};
use secopy_ipc::IpcCommand;

#[derive(Debug, Parser)]
#[command(
    name = "secopy",
    version,
    about = "Secopy — Secure, keyboard-first clipboard manager with AES-256-GCM vaults & Rhai scripting"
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
    /// Toggle the Spotlight-style Quick-Search clipboard popup
    Search,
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
    /// Pin an item so it stays at the top and is protected from eviction
    Pin {
        #[arg(default_value_t = 0)]
        index: usize,
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Unpin a pinned item
    Unpin {
        #[arg(default_value_t = 0)]
        index: usize,
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Attach a tag to an item
    Tag {
        /// Tag label (e.g. "work" or "#work")
        tag: String,
        #[arg(short, long, default_value_t = 0)]
        index: usize,
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Remove a tag from an item
    Untag {
        /// Tag label to remove
        tag: String,
        #[arg(short, long, default_value_t = 0)]
        index: usize,
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Set or clear a note on an item (omit text to clear)
    Note {
        /// Note content (omit to clear existing note)
        text: Option<String>,
        #[arg(short, long, default_value_t = 0)]
        index: usize,
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Synchronize a non-encrypted tab bidirectionally with a folder
    Sync {
        /// Optional directory path to bind to the tab before syncing
        dir: Option<String>,
        #[arg(short, long)]
        tab: Option<String>,
    },
    /// Evaluate a sandboxed Rhai expression against Secopy history
    Eval {
        /// Rhai script expression (e.g. `read(0).to_upper()`)
        script: String,
    },
}

impl CliCommand {
    pub fn into_ipc(self) -> anyhow::Result<IpcCommand> {
        Ok(match self {
            Self::Toggle => IpcCommand::Toggle,
            Self::Search => IpcCommand::QuickSearch,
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
            Self::Pin { index, tab } => IpcCommand::Pin {
                index,
                tab,
                pinned: true,
            },
            Self::Unpin { index, tab } => IpcCommand::Pin {
                index,
                tab,
                pinned: false,
            },
            Self::Tag { tag, index, tab } => IpcCommand::Tag {
                index,
                tab,
                tag,
                remove: false,
            },
            Self::Untag { tag, index, tab } => IpcCommand::Tag {
                index,
                tab,
                tag,
                remove: true,
            },
            Self::Note { text, index, tab } => IpcCommand::Note {
                index,
                tab,
                note: text,
            },
            Self::Sync { dir, tab } => IpcCommand::Sync { tab, dir },
            Self::Eval { script } => IpcCommand::Eval { script },
        })
    }
}
