//! The home directory, `/run` and `/tmp` start out empty, and only the paths
//! listed here are added back. If bubblewrap can't set this up, nothing runs.
//! There is no fallback without a sandbox.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{home, runtime_dir};
use crate::{Error, Result};

/// Session variables that are passed on. Everything else is dropped.
const SESSION_VARIABLES: &[&str] = &[
    "USER",
    "LANG",
    "LC_ALL",
    "TZ",
    "XCURSOR_SIZE",
    "XCURSOR_THEME",
];

/// System paths, mounted read-only. The programs are in `/nix/store`. The Nix
/// daemon's socket is somewhere else and stays out.
const SYSTEM_PATHS: &[&str] = &[
    "/nix/store",
    "/usr",
    // Where programs on most distributions look for their loader and libraries.
    // NixOS doesn't have it.
    "/lib",
    "/lib64",
    "/etc",
    "/sys",
    "/run/current-system",
    "/run/opengl-driver",
    "/run/opengl-driver-32",
    "/run/udev",
];

const DEVICES: &[&str] = &["/dev/dri", "/dev/snd", "/dev/ntsync"];

/// The name inside the sandbox.
const WAYLAND_DISPLAY: &str = "wayland-0";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Share {
    pub path: PathBuf,
    pub writable: bool,
}

#[derive(Debug, Clone)]
pub struct Sandbox {
    home: PathBuf,
    runtime_dir: PathBuf,
    wayland: Option<PathBuf>,
    x11: Option<OsString>,
    controllers: Vec<PathBuf>,
    /// Path on the host, path inside, writable.
    binds: Vec<(PathBuf, PathBuf, bool)>,
    variables: BTreeMap<OsString, OsString>,
    network: bool,
    work_dir: PathBuf,
}

impl Sandbox {
    /// Programs start in `work_dir`, which has to be inside something that's
    /// bound or shared.
    pub fn new(work_dir: impl Into<PathBuf>) -> Result<Self> {
        let home = home()?;
        let runtime_dir = runtime_dir()?;
        let variables = SESSION_VARIABLES
            .iter()
            .filter_map(|&name| Some((name.into(), env::var_os(name)?)))
            .collect();
        Ok(Self {
            home,
            runtime_dir,
            wayland: None,
            x11: None,
            controllers: controllers(),
            binds: Vec::new(),
            variables,
            network: true,
            work_dir: work_dir.into(),
        })
    }

    /// Only for Penning's own folders. Folders picked by the user go through
    /// [`Self::share`], which checks them.
    pub fn bind(&mut self, source: &Path, target: &Path, writable: bool) -> &mut Self {
        self.binds
            .push((source.to_path_buf(), target.to_path_buf(), writable));
        self
    }

    pub fn share(&mut self, share: &Share, private: &Path) -> Result<&mut Self> {
        let path = check_share(&share.path, &self.home, private)?;
        Ok(self.bind(&path, &share.path, share.writable))
    }

    pub fn bus(&mut self, socket: &Path) -> &mut Self {
        let target = self.runtime_dir.join("bus");
        let mut address = OsString::from("unix:path=");
        address.push(&target);
        self.bind(socket, &target, false)
            .variable("DBUS_SESSION_BUS_ADDRESS", address)
    }

    pub fn wayland(&mut self, socket: &Path) -> &mut Self {
        self.wayland = Some(socket.to_path_buf());
        self
    }

    pub fn variable(&mut self, name: &str, value: impl AsRef<OsStr>) -> &mut Self {
        self.variables.insert(name.into(), value.as_ref().into());
        self
    }

    pub fn network(&mut self, allowed: bool) -> &mut Self {
        self.network = allowed;
        self
    }

    /// With access to the session's X server, a program can watch every other
    /// X11 client. Gamescope brings its own, so this is only needed without it.
    pub fn x11(&mut self, allowed: bool) -> &mut Self {
        self.x11 = env::var_os("DISPLAY").filter(|_| allowed);
        self
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Up to and including the `--` before the program.
    pub fn arguments(&self) -> Vec<OsString> {
        let mut args = Arguments::default();
        args.add([
            "--unshare-user",
            "--unshare-pid",
            "--unshare-uts",
            "--unshare-cgroup",
            "--new-session",
        ]);
        args.add(["--hostname", "chamber"]);
        if !self.network {
            args.add(["--unshare-net"]);
        }
        if self.x11.is_none() {
            // X11 passes images through SysV shared memory. Without X11,
            // nothing in here needs the host's.
            args.add(["--unshare-ipc"]);
        }

        args.add(["--tmpfs", "/tmp"]);
        args.add(["--tmpfs", "/run"]);
        args.add(["--proc", "/proc"]);
        args.add(["--dev", "/dev"]);
        for path in SYSTEM_PATHS {
            args.add(["--ro-bind-try", path, path]);
        }
        args.add(["--symlink", "usr/bin", "/bin"]);
        for path in DEVICES {
            args.add(["--dev-bind-try", path, path]);
        }
        for path in &self.controllers {
            args.mount("--dev-bind-try", path, path);
        }

        args.add(["--perms", "0700", "--dir"]);
        args.push(&self.runtime_dir);
        if let Some(socket) = &self.wayland {
            args.mount("--ro-bind", socket, &self.runtime_dir.join(WAYLAND_DISPLAY));
        }
        for name in ["pipewire-0", "pulse"] {
            let socket = self.runtime_dir.join(name);
            args.mount("--ro-bind-try", &socket, &socket);
        }
        if let Some(display) = self.x11.as_deref().and_then(x11_socket) {
            args.mount("--ro-bind-try", &display, &display);
        }

        args.add(["--perms", "0700", "--tmpfs"]);
        args.push(&self.home);
        // Mount parents first, so they don't cover anything inside them.
        let mut binds: Vec<_> = self.binds.iter().collect();
        binds.sort_by(|a, b| a.1.cmp(&b.1));
        for (source, target, writable) in binds {
            args.mount(
                if *writable { "--bind" } else { "--ro-bind" },
                source,
                target,
            );
        }

        args.add(["--clearenv"]);
        args.variable("HOME", &self.home);
        args.variable("XDG_RUNTIME_DIR", &self.runtime_dir);
        args.variable("PATH", "/run/current-system/sw/bin:/usr/bin");
        // If no address is set, libraries start their own bus through X11.
        args.variable("DBUS_SESSION_BUS_ADDRESS", "disabled:");
        if self.wayland.is_some() {
            args.variable("XDG_SESSION_TYPE", "wayland");
            args.variable("WAYLAND_DISPLAY", WAYLAND_DISPLAY);
        }
        if let Some(display) = &self.x11 {
            args.variable("DISPLAY", display);
        }
        for (name, value) in &self.variables {
            args.variable(name, value);
        }

        args.add(["--chdir"]);
        args.push(&self.work_dir);
        args.add(["--"]);
        args.0
    }
}

#[derive(Default)]
struct Arguments(Vec<OsString>);

impl Arguments {
    fn add<const N: usize>(&mut self, items: [&str; N]) {
        self.0.extend(items.map(OsString::from));
    }

    fn push(&mut self, item: impl AsRef<OsStr>) {
        self.0.push(item.as_ref().into());
    }

    fn mount(&mut self, option: &str, source: &Path, target: &Path) {
        self.push(option);
        self.push(source);
        self.push(target);
    }

    fn variable(&mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) {
        self.push("--setenv");
        self.push(name);
        self.push(value);
    }
}

fn x11_socket(display: &OsStr) -> Option<PathBuf> {
    let number = display.to_str()?.strip_prefix(':')?.split('.').next()?;
    number
        .parse::<u32>()
        .ok()
        .map(|n| PathBuf::from(format!("/tmp/.X11-unix/X{n}")))
}

/// Rejects folders that would defeat the sandbox. That's the home directory or
/// a parent of it, and anything that is, contains or is inside a system
/// directory or Penning's own data. Symlinks are resolved first.
fn check_share(path: &Path, home: &Path, private: &Path) -> Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(real) if path.is_absolute() && real.is_dir() && is_harmless(&real, home, private) => {
            Ok(real)
        }
        _ => Err(Error::Share(path.to_path_buf())),
    }
}

/// Decides what to share so a chamber can read `file`, which must not have
/// symlinks in its path. Usually that's the whole folder, because installers
/// often keep data next to them. If sharing the folder would defeat the
/// sandbox, it's only the file.
pub(crate) fn lendable(file: &Path, home: &Path, private: &Path) -> Result<PathBuf> {
    if let Some(folder) = file.parent()
        && let Ok(folder) = check_share(folder, home, private)
    {
        return Ok(folder);
    }
    if is_harmless(file, home, private) {
        return Ok(file.to_path_buf());
    }
    Err(Error::Share(file.to_path_buf()))
}

/// Whether every sandbox can see `path` anyway.
pub(crate) fn is_system(path: &Path) -> bool {
    SYSTEM_PATHS.iter().any(|dir| path.starts_with(dir))
}

fn is_harmless(real: &Path, home: &Path, private: &Path) -> bool {
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let private = fs::canonicalize(private).unwrap_or_else(|_| private.to_path_buf());

    // Removable drives are mounted in /run/media.
    let system = [
        "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/nix", "/proc", "/root", "/sys",
        "/tmp", "/usr", "/var",
    ]
    .iter()
    .any(|dir| real.starts_with(dir))
        || (real.starts_with("/run") && !is_below(real, Path::new("/run/media")));

    !(system || home.starts_with(real) || real.starts_with(&private) || private.starts_with(real))
}

fn is_below(path: &Path, parent: &Path) -> bool {
    path != parent && path.starts_with(parent)
}

/// Input devices that udev recognizes as game controllers. With all of
/// `/dev/input`, a program could read the keyboard at any time.
fn controllers() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    let mut devices: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let number = fs::read_to_string(entry.path().join("dev")).ok()?;
            let record = fs::read_to_string(format!("/run/udev/data/c{}", number.trim())).ok()?;
            is_controller(&record).then(|| Path::new("/dev/input").join(entry.file_name()))
        })
        .collect();
    devices.sort();
    devices
}

fn is_controller(udev_record: &str) -> bool {
    let has = |property: &str| udev_record.lines().any(|line| line == property);
    has("E:ID_INPUT_JOYSTICK=1") && !has("E:ID_INPUT_KEYBOARD=1") && !has("E:ID_INPUT_MOUSE=1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_controllers_are_passed_through() {
        assert!(is_controller("I:1\nE:ID_INPUT=1\nE:ID_INPUT_JOYSTICK=1\n"));
        assert!(!is_controller("E:ID_INPUT=1\nE:ID_INPUT_KEYBOARD=1\n"));
        assert!(!is_controller(
            "E:ID_INPUT_KEYBOARD=1\nE:ID_INPUT_JOYSTICK=1\n"
        ));
        assert!(!is_controller(""));
    }

    #[test]
    fn shares_that_would_undo_the_sandbox_are_refused() {
        let home = home().unwrap();
        let private = home.join(".local/share/penning");
        for path in [
            "/",
            "/etc",
            "/nix/store",
            "/run",
            "/run/user",
            "/home",
            "relative",
        ] {
            assert!(
                check_share(Path::new(path), &home, &private).is_err(),
                "{path} was accepted"
            );
        }
        assert!(check_share(&home, &home, &private).is_err());
    }

    #[test]
    fn files_are_lent_with_their_folder_if_it_can_be_shared() {
        // Not in `/tmp`, because that can't be shared.
        let tests = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
        let root = tempfile::tempdir_in(tests.parent().unwrap()).unwrap();
        let home = root.path().join("home");
        let private = home.join("data/penning");
        let downloads = home.join("downloads");
        fs::create_dir_all(&private).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        let lent = |file: &Path| lendable(file, &home, &private).ok();
        assert_eq!(lent(&downloads.join("setup.exe")), Some(downloads.clone()));
        for alone in [home.join("setup.exe"), home.join("data/setup.exe")] {
            assert_eq!(lent(&alone), Some(alone.clone()));
        }
        assert_eq!(lent(&private.join("setup.exe")), None);
        assert_eq!(lent(Path::new("/etc/setup.exe")), None);
    }

    #[test]
    fn x11_displays_map_to_their_socket() {
        assert_eq!(
            x11_socket(OsStr::new(":0.0")),
            Some("/tmp/.X11-unix/X0".into())
        );
        assert_eq!(x11_socket(OsStr::new("host:0")), None);
        assert_eq!(x11_socket(OsStr::new(":../x")), None);
    }
}
