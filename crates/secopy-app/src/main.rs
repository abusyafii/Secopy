// SPDX-License-Identifier: GPL-3.0-or-later

mod bridge;
mod cli;
mod ui;

use anyhow::Result;
use chrono::{Duration, Utc};
use clap::Parser;
use secopy_core::{AppConfig, AppPaths, ClipboardContent};
use secopy_crypto::{KeyringStore, SensitiveDetector};
use secopy_ipc::{IpcCommand, IpcError};
use secopy_script::ScriptEngine;
use secopy_storage::{sync_tab_with_folder, Storage};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::bridge::EventBridge;
use crate::cli::{Cli, CliCommand};
use crate::ui::app::{BootData, SecopyApp};

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("secopy=info")),
        )
        .init();

    let cli = Cli::parse();
    let is_search_cmd = matches!(cli.command, Some(CliCommand::Search));

    #[cfg(target_os = "linux")]
    if cli.command.is_none() || is_search_cmd {
        configure_linux_window_backend();
    }

    let paths = AppPaths::resolve()?;
    paths.ensure_dirs()?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("secopy-bg")
        .enable_all()
        .build()?;

    let socket_path = paths.ipc_socket_path();

    // If a CLI subcommand was specified, forward to running daemon (or execute offline for storage commands).
    // Exception: `secopy search` cold-starts the daemon directly in Quick-Search mode when offline.
    let mut start_in_quick_search = false;
    if let Some(subcmd) = cli.command {
        let ipc_cmd = subcmd.into_ipc()?;
        let response =
            runtime.block_on(secopy_ipc::try_send_command(&socket_path, ipc_cmd.clone()))?;
        if let Some(resp) = response {
            if !resp.ok {
                anyhow::bail!("{}", resp.message);
            }
            if let Some(data) = resp.data {
                if !data.is_empty() {
                    print!("{data}");
                    if !data.ends_with('\n') {
                        println!();
                    }
                }
            }
            return Ok(());
        }

        if matches!(ipc_cmd, IpcCommand::QuickSearch) {
            info!("Secopy daemon not running; cold-starting directly in Quick-Search mode");
            start_in_quick_search = true;
        } else {
            return handle_offline_cli(&paths, ipc_cmd);
        }
    }

    // Single-instance check: if Secopy is already running, toggle its window (or Quick-Search) and exit.
    let (ipc_guard, ipc_rx) = match runtime.block_on(secopy_ipc::start_server(socket_path.clone()))
    {
        Ok(pair) => pair,
        Err(IpcError::AlreadyRunning) => {
            let cmd = if start_in_quick_search {
                info!("Secopy is already running; sending quick_search command");
                IpcCommand::QuickSearch
            } else {
                info!("Secopy is already running; sending toggle command");
                IpcCommand::Toggle
            };
            let _ = runtime.block_on(secopy_ipc::try_send_command(&socket_path, cmd))?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let config = AppConfig::load_from_path(&paths.config_file())?;
    let storage = Storage::open(
        &paths.database_file(),
        &paths.blobs_dir(),
        config.max_items_per_tab,
    )?;

    let _ = storage.purge_expired_items();
    if config.use_os_keyring && storage.has_vault().unwrap_or(false) {
        if let Ok(Some(secret)) = KeyringStore::default().load_passphrase() {
            match storage.unlock_vault(&secret) {
                Ok(()) => info!("vault unlocked automatically via OS keyring"),
                Err(err) => {
                    warn!(error = %err, "stored OS keyring passphrase failed to unlock vault");
                }
            }
        }
    }

    let script_engine = ScriptEngine::load_from_dir(&paths.scripts_dir());
    let platform_services =
        runtime.block_on(secopy_platform::init_platform(&config.toggle_shortcut));
    let clipboard = platform_services.clipboard.clone();
    let tray = platform_services.tray.clone();
    let shortcut = platform_services.shortcut.clone();
    let bridge = EventBridge::spawn(platform_services, ipc_rx, storage.clone(), runtime.handle());

    let boot_data = BootData {
        paths,
        config,
        storage,
        script_engine,
        clipboard,
        tray,
        shortcut,
        bridge,
        start_hidden: cli.start_hidden,
        start_in_quick_search,
        ipc_guard,
        runtime,
    };

    let boot_cell = std::cell::RefCell::new(Some(boot_data));
    let system_font = ui::font::resolve_system_font();

    iced::daemon(SecopyApp::title, SecopyApp::update, SecopyApp::view)
        .default_font(system_font)
        .subscription(SecopyApp::subscription)
        .theme(SecopyApp::theme)
        .run_with(move || {
            let data = boot_cell
                .borrow_mut()
                .take()
                .expect("Secopy boot data already consumed");
            SecopyApp::boot(data)
        })
        .map_err(|err| anyhow::anyhow!("GUI runtime error: {err}"))?;

    Ok(())
}

/// Selects X11/`XWayland` for the Iced GUI window when running on Wayland compositors
/// without data-control support (e.g. GNOME/Mutter with `XWayland`) so `iced 0.13`'s
/// hidden `tiny-skia` boot window stays unmapped (`Visibility::No`) instead of appearing
/// as a duplicate ghost icon in the desktop dock. Must run before spawning threads.
#[cfg(target_os = "linux")]
fn configure_linux_window_backend() {
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some_and(|v| !v.is_empty());
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    let force_wayland = std::env::var_os("SECOPY_FORCE_WAYLAND").is_some();

    if has_wayland
        && has_x11
        && !force_wayland
        && !secopy_platform::wayland_data_control_available()
    {
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
    }
}

fn handle_offline_cli(paths: &AppPaths, cmd: IpcCommand) -> Result<()> {
    let config = AppConfig::load_from_path(&paths.config_file())?;
    let storage = Storage::open(
        &paths.database_file(),
        &paths.blobs_dir(),
        config.max_items_per_tab,
    )?;
    let _ = storage.purge_expired_items();

    if config.use_os_keyring && storage.has_vault().unwrap_or(false) {
        if let Ok(Some(secret)) = KeyringStore::default().load_passphrase() {
            let _ = storage.unlock_vault(&secret);
        }
    }

    match cmd {
        IpcCommand::Read { index, tab } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            let item = storage
                .get_item_by_index(target_tab.id, index)?
                .ok_or_else(|| anyhow::anyhow!("no item at index {index}"))?;
            if item.is_encrypted && item.formats.is_empty() {
                anyhow::bail!(
                    "tab '{}' is encrypted and the vault is locked",
                    target_tab.name
                );
            }
            if let Some(text) = item.primary_text() {
                println!("{text}");
            } else {
                println!("{}", item.preview_text);
            }
            Ok(())
        }
        IpcCommand::Add {
            text,
            tab,
            sensitive,
        } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            let content = ClipboardContent::from_text(text);
            let detected = config.auto_detect_sensitive
                && SensitiveDetector.inspect_content(&content).is_some();
            let is_sensitive = sensitive || detected;
            let expires_at = if is_sensitive && config.sensitive_ttl_seconds > 0 {
                Some(Utc::now() + Duration::seconds(config.sensitive_ttl_seconds as i64))
            } else {
                None
            };
            storage.insert_or_bump_with_options(
                target_tab.id,
                &content,
                is_sensitive,
                expires_at,
            )?;
            Ok(())
        }
        IpcCommand::List { tab, limit } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            let items = storage.list_items(target_tab.id, limit)?;
            for (i, item) in items.iter().enumerate() {
                let preview = if item.is_sensitive && config.mask_sensitive_items {
                    "•••••••• (sensitive)".to_string()
                } else {
                    item.preview_text.replace('\n', " ")
                };
                let pin_prefix = if item.is_pinned { "[PIN] " } else { "" };
                let tags_suffix = if item.tags.is_empty() {
                    String::new()
                } else {
                    format!(
                        " ({})",
                        item.tags
                            .iter()
                            .map(|t| format!("#{t}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                };
                println!(
                    "{i}: {pin_prefix}[{kind}] {preview}{tags_suffix}",
                    kind = item.kind.badge_label()
                );
            }
            Ok(())
        }
        IpcCommand::Tab { name, encrypted } => {
            if let Some(tab_name) = name {
                if storage.find_tab_by_name(&tab_name)?.is_none() {
                    storage.create_tab_with_options(
                        &tab_name,
                        config.max_items_per_tab,
                        encrypted,
                    )?;
                }
                println!("{tab_name}");
            } else {
                for tab in storage.list_tabs()? {
                    let mut flags = Vec::new();
                    if tab.is_encrypted {
                        flags.push("encrypted".to_string());
                    }
                    if let Some(dir) = &tab.sync_dir {
                        flags.push(format!("sync:{dir}"));
                    }
                    if flags.is_empty() {
                        println!("{}", tab.name);
                    } else {
                        println!("{} [{}]", tab.name, flags.join(", "));
                    }
                }
            }
            Ok(())
        }
        IpcCommand::Pin { index, tab, pinned } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            let item = storage
                .get_item_by_index(target_tab.id, index)?
                .ok_or_else(|| anyhow::anyhow!("no item at index {index}"))?;
            storage.set_pinned(item.id, pinned)?;
            Ok(())
        }
        IpcCommand::Tag {
            index,
            tab,
            tag,
            remove,
        } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            let item = storage
                .get_item_by_index(target_tab.id, index)?
                .ok_or_else(|| anyhow::anyhow!("no item at index {index}"))?;
            if remove {
                storage.remove_tag(item.id, &tag)?;
            } else {
                storage.add_tag(item.id, &tag)?;
            }
            Ok(())
        }
        IpcCommand::Note { index, tab, note } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            let item = storage
                .get_item_by_index(target_tab.id, index)?
                .ok_or_else(|| anyhow::anyhow!("no item at index {index}"))?;
            storage.set_note(item.id, note.as_deref())?;
            Ok(())
        }
        IpcCommand::Sync { tab, dir } => {
            let target_tab = resolve_tab(&storage, tab.as_deref())?;
            if let Some(path) = dir {
                storage.set_tab_sync_dir(target_tab.id, Some(&path))?;
            }
            let summary = sync_tab_with_folder(&storage, target_tab.id, &config.build_guard())?;
            println!(
                "synced '{}': {} exported, {} imported",
                target_tab.name, summary.exported, summary.imported
            );
            Ok(())
        }
        IpcCommand::Eval { script } => {
            let default_tab = storage.default_tab()?;
            let out = ScriptEngine::eval_expression(
                &script,
                &storage,
                default_tab.id,
                config.max_items_per_tab,
            )?;
            if !out.is_empty() {
                println!("{out}");
            }
            Ok(())
        }
        _ => anyhow::bail!("Secopy daemon is not running. Start it with `secopy` first."),
    }
}

fn resolve_tab(storage: &Storage, name: Option<&str>) -> Result<secopy_core::Tab> {
    if let Some(tab_name) = name {
        storage
            .find_tab_by_name(tab_name)?
            .ok_or_else(|| anyhow::anyhow!("tab not found: {tab_name}"))
    } else {
        Ok(storage.default_tab()?)
    }
}
