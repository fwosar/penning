//! Programs in a chamber can't talk to GameMode. The filtered bus blocks it,
//! and their PIDs mean nothing on the host. So Penning registers them. GameMode
//! notices by itself when a program is gone.

use std::fs;
use std::process::Command;

use crate::paths::tool;
use crate::{Context, Error, Result};

const BUS_NAME: &str = "com.feralinteractive.GameMode";
const OBJECT_PATH: &str = "/com/feralinteractive/GameMode";

/// `pid` is the PID inside the sandbox that the systemd scope `unit` runs.
pub(crate) fn register(unit: &str, pid: i32) -> Result<()> {
    let failed = |reason: String| Error::GameMode(reason);
    let pid = host_pid(unit, pid).ok_or_else(|| failed("the program is gone".into()))?;
    let output = Command::new(tool("busctl")?)
        .args([
            "--user",
            "--timeout=5",
            "call",
            BUS_NAME,
            OBJECT_PATH,
            BUS_NAME,
        ])
        .args(["RegisterGame", "i", &pid.to_string()])
        .output()
        .context(|| "running busctl".into())?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        return Err(failed(reason.trim().into()));
    }
    match String::from_utf8_lossy(&output.stdout).trim() {
        "i 0" => Ok(()),
        answer => Err(failed(format!("it answered {answer}"))),
    }
}

/// The sandbox's PID comes from inside, so only processes of this unit are
/// considered.
fn host_pid(unit: &str, pid: i32) -> Option<i32> {
    let entries = fs::read_dir("/proc").ok()?.flatten();
    entries
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .find(|host: &i32| {
            let read =
                |name: &str| fs::read_to_string(format!("/proc/{host}/{name}")).unwrap_or_default();
            inner_pid(&read("status")) == Some(pid)
                && read("cgroup")
                    .lines()
                    .any(|line| line.rsplit('/').next() == Some(unit))
        })
}

/// A process's PID in the first namespace below ours.
fn inner_pid(status: &str) -> Option<i32> {
    let numbers = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))?;
    numbers.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_inside_the_sandbox_are_read() {
        assert_eq!(inner_pid("Name:\ta\nNSpid:\t4711\t12\t3\n"), Some(12));
        assert_eq!(inner_pid("Name:\ta\nNSpid:\t4711\n"), None);
    }
}
