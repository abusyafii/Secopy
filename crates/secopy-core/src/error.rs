// SPDX-License-Identifier: GPL-3.0-or-later

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("failed to resolve standard application directories")]
    MissingAppDirs,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to parse configuration: {0}")]
    ConfigDeserialize(#[from] toml::de::Error),

    #[error("failed to serialize configuration: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    #[error("invalid tab name: {0}")]
    InvalidTabName(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;
