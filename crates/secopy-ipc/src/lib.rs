// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("IPC serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("another Secopy instance is already running")]
    AlreadyRunning,

    #[error("IPC is not yet implemented on this platform")]
    UnsupportedPlatform,
}

pub type Result<T> = std::result::Result<T, IpcError>;

/// Commands exchanged between CLI invocations and the running Secopy daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcCommand {
    Ping,
    Toggle,
    Show,
    Hide,
    Pause,
    Resume,
    Quit,
}

/// Response returned by the Secopy daemon to an IPC client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: String,
}

impl IpcResponse {
    #[must_use]
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
        }
    }
}

/// Guard that removes the Unix socket file when the daemon shuts down.
pub struct IpcServerGuard {
    socket_path: PathBuf,
}

impl Drop for IpcServerGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/// Sends a command to a running Secopy instance. Returns `Ok(None)` if no instance is listening.
pub async fn try_send_command(
    socket_path: &Path,
    command: IpcCommand,
) -> Result<Option<IpcResponse>> {
    #[cfg(unix)]
    {
        unix_impl::try_send_command(socket_path, command).await
    }
    #[cfg(not(unix))]
    {
        let _ = (socket_path, command);
        Err(IpcError::UnsupportedPlatform)
    }
}

/// Binds the IPC listener for the primary Secopy daemon, removing any stale socket first.
pub async fn start_server(
    socket_path: PathBuf,
) -> Result<(IpcServerGuard, mpsc::UnboundedReceiver<IpcCommand>)> {
    #[cfg(unix)]
    {
        unix_impl::start_server(socket_path).await
    }
    #[cfg(not(unix))]
    {
        let _ = socket_path;
        Err(IpcError::UnsupportedPlatform)
    }
}

#[cfg(unix)]
mod unix_impl {
    use std::path::{Path, PathBuf};

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::mpsc;
    use tracing::warn;

    use crate::{IpcCommand, IpcError, IpcResponse, IpcServerGuard, Result};

    pub async fn try_send_command(
        socket_path: &Path,
        command: IpcCommand,
    ) -> Result<Option<IpcResponse>> {
        if !socket_path.exists() {
            return Ok(None);
        }

        let Ok(mut stream) = UnixStream::connect(socket_path).await else {
            return Ok(None);
        };

        let mut payload = serde_json::to_string(&command)?;
        payload.push('\n');
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        if line.trim().is_empty() {
            return Ok(Some(IpcResponse::ok("accepted")));
        }
        let resp: IpcResponse = serde_json::from_str(&line)?;
        Ok(Some(resp))
    }

    pub async fn start_server(
        socket_path: PathBuf,
    ) -> Result<(IpcServerGuard, mpsc::UnboundedReceiver<IpcCommand>)> {
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        if socket_path.exists() {
            if try_send_command(&socket_path, IpcCommand::Ping)
                .await?
                .is_some()
            {
                return Err(IpcError::AlreadyRunning);
            }
            // Stale socket from a previous crash — safe to remove.
            let _ = std::fs::remove_file(&socket_path);
        }

        let listener = UnixListener::bind(&socket_path)?;
        let (tx, rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            loop {
                let (stream, _) = match listener.accept().await {
                    Ok(conn) => conn,
                    Err(err) => {
                        warn!(error = %err, "IPC accept error");
                        break;
                    }
                };

                let tx_clone = tx.clone();
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.is_ok() && !line.trim().is_empty() {
                        let response = match serde_json::from_str::<IpcCommand>(line.trim()) {
                            Ok(IpcCommand::Ping) => IpcResponse::ok("pong"),
                            Ok(cmd) => {
                                let _ = tx_clone.send(cmd);
                                IpcResponse::ok("ok")
                            }
                            Err(err) => IpcResponse {
                                ok: false,
                                message: format!("invalid command: {err}"),
                            },
                        };
                        if let Ok(mut encoded) = serde_json::to_string(&response) {
                            encoded.push('\n');
                            let _ = write_half.write_all(encoded.as_bytes()).await;
                        }
                    }
                });
            }
        });

        Ok((IpcServerGuard { socket_path }, rx))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn server_receives_commands_and_enforces_single_instance() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("secopy-test.sock");

        let (_guard, mut rx) = start_server(sock.clone()).await.unwrap();

        // Second server on same socket fails with AlreadyRunning.
        assert!(matches!(
            start_server(sock.clone()).await,
            Err(IpcError::AlreadyRunning)
        ));

        let resp = try_send_command(&sock, IpcCommand::Toggle)
            .await
            .unwrap()
            .unwrap();
        assert!(resp.ok);
        assert_eq!(rx.recv().await, Some(IpcCommand::Toggle));
    }
}
