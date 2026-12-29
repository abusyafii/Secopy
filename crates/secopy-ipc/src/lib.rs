// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcCommand {
    Ping,
    Toggle,
    QuickSearch,
    Show,
    Hide,
    Pause,
    Resume,
    Quit,
    LockVault,
    /// Read item text at `index` (0 = most recent) in optional `tab` (default tab if `None`).
    Read {
        index: usize,
        tab: Option<String>,
    },
    /// Add text to optional `tab`, optionally marked as sensitive with TTL.
    Add {
        text: String,
        tab: Option<String>,
        sensitive: bool,
    },
    /// Copy item at `index` (or literal `text`) to the OS clipboard.
    Copy {
        index: Option<usize>,
        text: Option<String>,
        tab: Option<String>,
    },
    /// List recent items in optional `tab`.
    List {
        tab: Option<String>,
        limit: usize,
    },
    /// List all tabs, or create/switch to a named tab.
    Tab {
        name: Option<String>,
        encrypted: bool,
    },
    /// Pin or unpin an item by index.
    Pin {
        index: usize,
        tab: Option<String>,
        pinned: bool,
    },
    /// Add or remove a tag on an item by index.
    Tag {
        index: usize,
        tab: Option<String>,
        tag: String,
        remove: bool,
    },
    /// Set or clear a note on an item by index.
    Note {
        index: usize,
        tab: Option<String>,
        note: Option<String>,
    },
    /// Sync a tab with its configured folder (optionally setting the folder first).
    Sync {
        tab: Option<String>,
        dir: Option<String>,
    },
    /// Evaluate a Rhai script expression against Secopy storage.
    Eval {
        script: String,
    },
}

/// Structured response returned by the Secopy daemon to an IPC client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

impl IpcResponse {
    #[must_use]
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn ok_data(data: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: "ok".to_string(),
            data: Some(data.into()),
        }
    }

    #[must_use]
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            data: None,
        }
    }
}

/// Incoming IPC request paired with a one-shot reply channel.
#[derive(Debug)]
pub struct IpcRequest {
    pub command: IpcCommand,
    pub reply: oneshot::Sender<IpcResponse>,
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
#[allow(clippy::unused_async)]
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
#[allow(clippy::unused_async)]
pub async fn start_server(
    socket_path: PathBuf,
) -> Result<(IpcServerGuard, mpsc::UnboundedReceiver<IpcRequest>)> {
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
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::{mpsc, oneshot};
    use tracing::warn;

    use crate::{IpcCommand, IpcError, IpcRequest, IpcResponse, IpcServerGuard, Result};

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
    ) -> Result<(IpcServerGuard, mpsc::UnboundedReceiver<IpcRequest>)> {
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
                            Ok(command) => {
                                let (reply_tx, reply_rx) = oneshot::channel();
                                if tx_clone
                                    .send(IpcRequest {
                                        command,
                                        reply: reply_tx,
                                    })
                                    .is_err()
                                {
                                    IpcResponse::err("daemon shutting down")
                                } else {
                                    match tokio::time::timeout(Duration::from_secs(5), reply_rx)
                                        .await
                                    {
                                        Ok(Ok(resp)) => resp,
                                        Ok(Err(_)) => IpcResponse::ok("accepted"),
                                        Err(_) => IpcResponse::err("daemon timed out"),
                                    }
                                }
                            }
                            Err(err) => IpcResponse::err(format!("invalid command: {err}")),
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
    async fn server_receives_commands_replies_with_data_and_enforces_single_instance() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("secopy-test.sock");

        let (_guard, mut rx) = start_server(sock.clone()).await.unwrap();

        assert!(matches!(
            start_server(sock.clone()).await,
            Err(IpcError::AlreadyRunning)
        ));

        let handler = tokio::spawn(async move {
            let req = rx.recv().await.unwrap();
            assert_eq!(
                req.command,
                IpcCommand::Read {
                    index: 0,
                    tab: None
                }
            );
            let _ = req.reply.send(IpcResponse::ok_data("hello from daemon"));
        });

        let resp = try_send_command(
            &sock,
            IpcCommand::Read {
                index: 0,
                tab: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert!(resp.ok);
        assert_eq!(resp.data.as_deref(), Some("hello from daemon"));
        handler.await.unwrap();
    }

    #[test]
    fn quick_search_command_roundtrips_json() {
        let encoded = serde_json::to_string(&IpcCommand::QuickSearch).unwrap();
        assert_eq!(encoded, r#"{"op":"quick_search"}"#);
        let decoded: IpcCommand = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, IpcCommand::QuickSearch);
    }
}
