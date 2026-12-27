//! Wine shows tray icons through the session bus, which a chamber can't reach.
//! A proxy outside the sandbox provides a bus where the chamber can register an
//! icon and answer calls about it, but nothing else.

use std::fs;
use std::io::{self, PipeReader, Read};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

use command_fds::{CommandFdExt, FdMapping};

use crate::paths::tool;
use crate::{Context, Error, Result};

const PROXY_FD: i32 = 3;

/// This name usually belongs to the whole desktop shell, so the chamber may
/// only call one of its methods.
const RULE: &str = "--call=org.kde.StatusNotifierWatcher=\
    org.kde.StatusNotifierWatcher.RegisterStatusNotifierItem@/StatusNotifierWatcher";

/// Provides the filtered bus at `socket` until every copy of the returned pipe
/// is closed.
pub(crate) fn serve(bus: &str, socket: &Path) -> Result<PipeReader> {
    match fs::remove_file(socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).context(|| format!("removing {}", socket.display()));
        }
        _ => {}
    }
    let (mut alive, ready) = io::pipe().context(|| "creating a pipe".into())?;
    let mut command = Command::new(tool("xdg-dbus-proxy")?);
    command
        .arg(format!("--fd={PROXY_FD}"))
        .arg(bus)
        .arg(socket)
        .args(["--filter", RULE])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .fd_mappings(vec![FdMapping {
            parent_fd: OwnedFd::from(ready),
            child_fd: PROXY_FD,
        }])
        .expect("there is only one descriptor");
    let mut proxy = command
        .spawn()
        .context(|| "running xdg-dbus-proxy".into())?;
    thread::spawn(move || proxy.wait());
    // Close our copy of the other end, so we notice if the proxy fails.
    drop(command);
    // It writes a byte once the socket exists.
    match alive.read(&mut [0]) {
        Ok(1) => Ok(alive),
        Ok(_) => Err(Error::NotStarted("xdg-dbus-proxy failed".into())),
        Err(e) => Err(e).context(|| "waiting for xdg-dbus-proxy".into()),
    }
}
