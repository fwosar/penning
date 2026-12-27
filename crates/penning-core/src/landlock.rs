//! Keeps a chamber away from the host's abstract sockets.
//!
//! Abstract sockets have no file, so hiding `/tmp` and `/run` doesn't hide
//! them. They belong to the network namespace, which a chamber with network
//! access shares with the host. Some X servers listen on one.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;

const CREATE_RULESET_VERSION: u32 = 1;
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;
/// Linux 6.12.
const FIRST_ABI_WITH_SCOPES: i64 = 6;

/// `struct landlock_ruleset_attr`
#[repr(C)]
struct Attributes {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// Limits this thread, and everything it starts, to abstract sockets created
/// after this call. Returns `false` if the kernel is too old for that.
///
/// No file access is handled here. Landlock would otherwise forbid mounting,
/// and Proton's container needs that.
pub fn scope_sockets() -> io::Result<bool> {
    // SAFETY: with this flag, the kernel takes no attributes and only returns a
    // number.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            ptr::null::<Attributes>(),
            0_usize,
            CREATE_RULESET_VERSION,
        )
    };
    if version < FIRST_ABI_WITH_SCOPES {
        return Ok(false);
    }
    let attributes = Attributes {
        handled_access_fs: 0,
        handled_access_net: 0,
        scoped: SCOPE_ABSTRACT_UNIX_SOCKET,
    };
    // SAFETY: the pointer and size describe `attributes`, which outlives the
    // call.
    let ruleset = checked(unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const attributes,
            size_of::<Attributes>(),
            0_u32,
        )
    })?;
    // SAFETY: the kernel just returned this descriptor, and nothing else owns
    // it.
    let ruleset = unsafe { OwnedFd::from_raw_fd(ruleset as i32) };
    // SAFETY: neither call touches memory. Landlock requires the first.
    unsafe {
        checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
        checked(libc::syscall(
            libc::SYS_landlock_restrict_self,
            ruleset.as_raw_fd(),
            0_u32,
        ))?;
    }
    Ok(true)
}

fn checked(result: i64) -> io::Result<i64> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}
