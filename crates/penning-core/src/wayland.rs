//! Gives a chamber a Wayland socket of its own. The compositor knows that
//! whoever connects there is sandboxed, and keeps privileged protocols such as
//! screen capture and clipboard managers to itself.

use std::ffi::CString;
use std::io::{self, PipeWriter};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::Path;

use wayrs_client::Connection;
use wayrs_client::global::BindError;
use wayrs_protocols::security_context_v1::WpSecurityContextManagerV1;

use crate::launcher::DESKTOP_ID;
use crate::{Context, Result};

/// Creates `socket`, which works until every copy of the returned pipe is
/// closed. Returns `None` if the compositor can't restrict clients.
pub(crate) fn restrict(socket: &Path, chamber: &str) -> Result<Option<PipeWriter>> {
    create(socket, chamber).context(|| "restricting access to the desktop".into())
}

fn create(socket: &Path, chamber: &str) -> io::Result<Option<PipeWriter>> {
    let mut connection = Connection::<()>::connect().map_err(io::Error::other)?;
    connection.blocking_roundtrip()?;
    let manager: WpSecurityContextManagerV1 = match connection.bind_singleton(1) {
        Ok(manager) => manager,
        Err(BindError::GlobalNotFound(_)) => return Ok(None),
        Err(error) => return Err(io::Error::other(error)),
    };
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    let (closed, alive) = io::pipe()?;
    let context = manager.create_listener(
        &mut connection,
        OwnedFd::from(listener),
        OwnedFd::from(closed),
    );
    let text = |text: &str| CString::new(text).map_err(io::Error::other);
    context.set_sandbox_engine(&mut connection, text(DESKTOP_ID)?);
    context.set_app_id(&mut connection, text(chamber)?);
    context.commit(&mut connection);
    // Also reports whether the compositor objected.
    connection.blocking_roundtrip()?;
    Ok(Some(alive))
}
