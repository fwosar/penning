//! Needs a systemd user session, bubblewrap and user namespaces.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU32, Ordering};

use penning_core::launch::confine;
use penning_core::paths::{home, tool};
use penning_core::sandbox::{Sandbox, Share};
use tempfile::TempDir;

fn unit() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("penning-sandbox-test-{}-{number}.scope", std::process::id())
}

struct Chamber {
    /// In the home directory, because the sandbox hides `/tmp`.
    root: TempDir,
    sandbox: Sandbox,
}

impl Chamber {
    fn new() -> Self {
        let cache = home().unwrap().join(".cache");
        fs::create_dir_all(&cache).unwrap();
        let root = tempfile::Builder::new()
            .prefix("penning-test-")
            .tempdir_in(cache)
            .unwrap();
        let prefix = root.path().join("data/chambers/one/prefix");
        fs::create_dir_all(&prefix).unwrap();
        let mut sandbox = Sandbox::new(&prefix).unwrap();
        sandbox.bind(&prefix, &prefix, true);
        Self { root, sandbox }
    }

    fn dir(&self, name: &str) -> PathBuf {
        let dir = self.root.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file"), "secret").unwrap();
        dir
    }

    fn share(&mut self, path: &Path, writable: bool) {
        let private = self.root.path().join("data");
        let share = Share {
            path: path.to_path_buf(),
            writable,
        };
        self.sandbox.share(&share, &private).unwrap();
    }

    fn run(&self, script: &str) -> Output {
        let program: Vec<OsString> = vec![tool("bash").unwrap().into(), "-c".into(), script.into()];
        let output = confine(&self.sandbox, &unit(), None, [], &program)
            .unwrap()
            .output()
            .unwrap();
        eprintln!("$ {script}\n{output:?}");
        output
    }

    #[track_caller]
    fn passes(&self, script: &str) {
        assert!(self.run(script).status.success(), "should pass: {script}");
    }

    #[track_caller]
    fn prints(&self, script: &str, expected: &str) {
        let output = self.run(script);
        assert!(output.status.success(), "should pass: {script}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    }
}

#[test]
fn the_prefix_is_writable_and_the_exit_code_comes_back() {
    let chamber = Chamber::new();
    chamber.passes("echo saved > inside");
    let saved = chamber.root.path().join("data/chambers/one/prefix/inside");
    assert_eq!(fs::read_to_string(saved).unwrap(), "saved\n");
    assert_eq!(chamber.run("exit 7").status.code(), Some(7));
}

#[test]
fn the_home_directory_and_other_chambers_are_hidden() {
    let chamber = Chamber::new();
    let private = chamber.dir("private");
    let other = chamber.dir("data/chambers/two/prefix");
    for dir in [private, other] {
        chamber.passes(&format!("[ ! -e '{}' ]", dir.display()));
    }
    // Only the path to the prefix is there.
    chamber.prints("ls -A ~", ".cache");
}

#[test]
fn shares_are_read_only_unless_marked_writable() {
    let mut chamber = Chamber::new();
    let read = chamber.dir("read");
    let write = chamber.dir("write");
    chamber.share(&read, false);
    chamber.share(&write, true);
    chamber.prints(&format!("cat '{}/file'", read.display()), "secret");
    chamber.passes(&format!("! touch '{}/new' 2>/dev/null", read.display()));
    chamber.passes(&format!("touch '{}/new'", write.display()));
    assert!(write.join("new").exists());
}

#[test]
fn penning_data_cannot_be_shared_even_through_a_link() {
    let mut chamber = Chamber::new();
    let data = chamber.root.path().join("data");
    let link = chamber.root.path().join("link");
    std::os::unix::fs::symlink(&data, &link).unwrap();
    for path in [data.clone(), data.join("chambers"), link] {
        let share = Share {
            path,
            writable: false,
        };
        assert!(chamber.sandbox.share(&share, &data).is_err());
    }
}

#[test]
fn session_services_are_out_of_reach() {
    let chamber = Chamber::new();
    chamber.passes("[ ! -e $XDG_RUNTIME_DIR/bus ] && [ ! -e $XDG_RUNTIME_DIR/systemd ]");
    chamber.passes("[ ! -e /run/dbus ] && [ ! -e /nix/var ] && [ ! -e /tmp/.X11-unix/X0 ]");
    chamber.passes("[ -z \"$DISPLAY\" ] && [ -z \"$SSH_AUTH_SOCK\" ]");
}

#[test]
fn keyboards_and_mice_are_not_exposed() {
    let chamber = Chamber::new();
    chamber.passes(
        "for d in /dev/input/event* /dev/input/mouse* /dev/input/mice; do
             [ -e \"$d\" ] || continue
             n=$(cat /sys/class/input/${d##*/}/dev)
             grep -q ID_INPUT_JOYSTICK=1 /run/udev/data/c$n || exit 1
         done",
    );
}

#[test]
fn other_processes_are_invisible() {
    let marker = "31536000.25";
    let mut outside = std::process::Command::new(tool("sleep").unwrap())
        .arg(marker)
        .spawn()
        .unwrap();
    let chamber = Chamber::new();
    // Split up, so the search doesn't find its own command line.
    let seen = chamber.run("grep -lF 31536000'.'25 /proc/[0-9]*/cmdline; [ $? -eq 1 ]");
    outside.kill().unwrap();
    outside.wait().unwrap();
    assert!(seen.status.success());
}

#[test]
fn the_network_can_be_cut() {
    let mut chamber = Chamber::new();
    chamber.passes("[ $(ls /sys/class/net | wc -l) -gt 0 ] && [ $(wc -l < /proc/net/dev) -gt 3 ]");
    chamber.sandbox.network(false);
    // Two header lines and the loopback device.
    chamber.passes("[ $(wc -l < /proc/net/dev) -eq 3 ]");
}

#[test]
fn the_filter_is_active() {
    let chamber = Chamber::new();
    // 2 means filter mode.
    chamber.passes("grep -q '^Seccomp:[[:space:]]*2' /proc/self/status");
}

#[test]
fn programs_of_the_host_start() {
    let chamber = Chamber::new();
    // On most distributions, they need more than just `/usr`.
    chamber.passes("/usr/bin/env true");
}
