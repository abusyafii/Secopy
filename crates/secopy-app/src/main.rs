// SPDX-License-Identifier: GPL-3.0-or-later

mod bridge;
mod cli;
mod ui;

use anyhow::Result;
use clap::Parser;
use secopy_core::{AppConfig, AppPaths};
use secopy_ipc::{IpcCommand, IpcError};
use secopy_storage::Storage;
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::bridge::EventBridge;
use crate::cli::Cli;
use crate::ui::app::{BootData, SecopyApp};

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("secopy=info")),
        )
        .init();

    let cli = Cli::parse();
    let paths = AppPaths::resolve()?;
    paths.ensure_dirs()?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let socket_path = paths.ipc_socket_path();

    // If a CLI subcommand was specified, forward it to the running daemon and exit.
    if let Some(subcmd) = cli.command {
        let ipc_cmd: IpcCommand = subcmd.into();
        let response = runtime.block_on(secopy_ipc::try_send_command(&socket_path, ipc_cmd))?;
        if let Some(resp) = response {
            if !resp.ok {
                anyhow::bail!("daemon rejected command: {}", resp.message);
            }
            return Ok(());
        }
        anyhow::bail!("Secopy is not running. Start it with `secopy` first.");
    }

    // Single-instance check: if Secopy is already running, toggle its window and exit.
    let (ipc_guard, ipc_rx) = match runtime.block_on(secopy_ipc::start_server(socket_path.clone()))
    {
        Ok(pair) => pair,
        Err(IpcError::AlreadyRunning) => {
            info!("Secopy is already running; sending toggle command");
            let _ = runtime.block_on(secopy_ipc::try_send_command(
                &socket_path,
                IpcCommand::Toggle,
            ))?;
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

    let platform_services =
        runtime.block_on(secopy_platform::init_platform(&config.toggle_shortcut));
    let clipboard = platform_services.clipboard.clone();
    let tray = platform_services.tray.clone();
    let bridge = EventBridge::spawn(platform_services, ipc_rx, runtime.handle());

    let boot_data = BootData {
        paths,
        config,
        storage,
        clipboard,
        tray,
        bridge,
        start_hidden: cli.start_hidden,
        ipc_guard,
        runtime,
    };

    let boot_cell = std::cell::RefCell::new(Some(boot_data));

    iced::daemon(SecopyApp::title, SecopyApp::update, SecopyApp::view)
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
