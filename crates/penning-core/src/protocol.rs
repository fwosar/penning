//! The client sends its standard streams, then one [`Message`]. The supervisor
//! answers [`Message::Run`] with [`Reply::Refused`] or [`Reply::Hidden`], or
//! with [`Reply::Started`] and later [`Reply::Exited`]. If the client
//! disconnects before that, the program is stopped, unless it's detached.
//!
//! Messages are JSON, one per line.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::Display;
use crate::gamescope::Gamescope;
use crate::sandbox::Share;

/// A chamber's programs could reach the supervisor, so don't trust what comes
/// from inside.
const MAX_MESSAGE_BYTES: u64 = 1024 * 1024;

/// Printed by a chamber's Wine session and its display once programs can use
/// them.
pub const READY: &str = "penning-ready";

/// A named pipe in the chamber. Writing a line to it ends the Wine session.
/// Standard input doesn't work for this, because umu doesn't pass it on.
pub const SESSION_PIPE: &str = "/tmp/.penning-session";

/// Settings that are fixed while a chamber is running and apply to all of its
/// programs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub proton: PathBuf,
    pub network: bool,
    pub display: Display,
    pub gamescope: Option<Gamescope>,
    pub shares: Vec<Share>,
}

impl Settings {
    /// Gamescope lacks what Wine needs for Wayland.
    pub fn wayland(&self) -> bool {
        self.gamescope.is_none() && self.display == Display::Wayland
    }

    /// Gamescope brings its own X server.
    pub fn x11(&self) -> bool {
        self.gamescope.is_none() && self.display == Display::X11
    }

    /// Whether programs can paste text that was copied on the desktop.
    pub fn pastes(&self) -> bool {
        self.gamescope.as_ref().is_some_and(|g| g.paste)
    }

    pub fn differences(&self, running: &Self) -> Vec<&'static str> {
        [
            (self.proton != running.proton, "Proton version"),
            (self.network != running.network, "network access"),
            (self.display != running.display, "display"),
            (self.gamescope != running.gamescope, "Gamescope"),
            (self.shares != running.shares, "shared folders"),
        ]
        .into_iter()
        .filter_map(|(differs, name)| differs.then_some(name))
        .collect()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Message {
    Run(Box<Request>),
    List,
    Stop(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub name: Option<String>,
    /// Keep the program running when the client disconnects.
    pub detached: bool,
    pub settings: Settings,
    /// Accept any Proton version if the chamber is already running.
    pub any_proton: bool,
    pub program: Vec<String>,
    /// The program needs the chamber to itself. It gets no session.
    pub exclusive: bool,
    /// The Windows program's file, if it was given as a path. It starts in its
    /// own folder, other programs start in the prefix.
    pub file: Option<PathBuf>,
    /// What to share read-only until the chamber closes, if this program starts
    /// it.
    pub lent: Option<PathBuf>,
    /// The command that keeps a Wine session open for Windows programs. It
    /// prints [`READY`] and waits for [`SESSION_PIPE`].
    pub session: Option<Vec<String>>,
    /// The chamber's variables, for the session. A program's own would affect
    /// all the others.
    pub session_variables: BTreeMap<String, String>,
    pub variables: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    pub programs: Vec<String>,
    /// Winetricks is running, so nothing else can.
    pub winetricks: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    /// The PID inside the sandbox.
    Started(i32),
    Exited(i32),
    Refused(String),
    /// The chamber was already running, so it can't be lent this file.
    Hidden(PathBuf),
    Running(Running),
    Stopping,
}

pub fn send(mut stream: &UnixStream, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

/// Returns `None` if the other side disconnected.
pub fn receive<T: DeserializeOwned>(stream: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    stream
        .take(MAX_MESSAGE_BYTES)
        .read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\n") {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

pub enum Streams {
    /// Inherited from this process.
    Own,
    Null,
    Log(File),
}

pub fn send_streams(stream: &UnixStream, streams: &Streams) -> io::Result<()> {
    let (stdin, stdout, stderr) = (io::stdin(), io::stdout(), io::stderr());
    let null = File::options().read(true).write(true).open("/dev/null")?;
    let streams = match streams {
        Streams::Own => [stdin.as_fd(), stdout.as_fd(), stderr.as_fd()],
        Streams::Null => [null.as_fd(); 3],
        Streams::Log(file) => [null.as_fd(), file.as_fd(), file.as_fd()],
    };
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&streams));
    sendmsg(
        stream,
        &[io::IoSlice::new(b"\0")],
        &mut control,
        SendFlags::NOSIGNAL,
    )?;
    Ok(())
}

pub fn receive_streams(stream: &UnixStream) -> io::Result<[OwnedFd; 3]> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0];
    recvmsg(
        stream,
        &mut [io::IoSliceMut::new(&mut byte)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let descriptors: Vec<OwnedFd> = control
        .drain()
        .filter_map(|message| match message {
            RecvAncillaryMessage::ScmRights(fds) => Some(fds),
            _ => None,
        })
        .flatten()
        .collect();
    descriptors
        .try_into()
        .map_err(|_| io::Error::other("expected three standard streams"))
}
