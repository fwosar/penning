pub mod art;
pub mod chamber;
mod clipboard;
pub mod config;
mod download;
pub mod found;
mod gamemode;
pub mod gamescope;
pub mod icon;
pub mod landlock;
pub mod launch;
mod launcher;
pub mod options;
pub mod paths;
pub mod played;
mod protocol;
pub mod proton;
pub mod sandbox;
pub mod seccomp;
pub mod steamgriddb;
pub mod supervisor;
mod tray;
pub mod voices;
mod wayland;
pub mod winetricks;

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} is not set")]
    MissingVariable(&'static str),
    #[error("{0} was not found in PATH")]
    MissingTool(&'static str),
    #[error("“{0}” cannot be the folder of a chamber: use letters, digits, “-” and “_”")]
    ChamberName(String),
    #[error("{0} cannot be shared with a chamber")]
    Share(PathBuf),
    #[error("Proton version “{0}” is not installed")]
    ProtonMissing(String),
    #[error("no Proton version is installed in {0}")]
    NoProton(PathBuf),
    #[error("there is no chamber “{0}”; “penning create” makes one")]
    NoChamber(String),
    #[error("{file}: {reason}")]
    Config { file: PathBuf, reason: String },
    #[error("{0}")]
    Refused(String),
    /// Files can only be lent to a chamber when it starts.
    #[error("the chamber is already running and cannot see {0}; close its programs first")]
    Hidden(PathBuf),
    #[error("the chamber did not start: {0}")]
    NotStarted(String),
    #[error("the chamber closed while the program was running")]
    Closed,
    #[error("GameMode could not be used: {0}")]
    GameMode(String),
    #[error("Proton could not be installed: {0}")]
    Proton(String),
    #[error("The voices could not be installed: {0}")]
    Voices(String),
    #[error("SteamGridDB does not accept the API key")]
    Key,
    #[error("SteamGridDB: {0}")]
    SteamGridDb(String),
    #[error("“{0}” is not valid UTF-8")]
    Encoding(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) trait Context<T> {
    fn context(self, context: impl FnOnce() -> String) -> Result<T>;
}

impl<T> Context<T> for std::io::Result<T> {
    fn context(self, context: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| Error::Io {
            context: context(),
            source,
        })
    }
}
