//! Linux programs stand in for Windows ones, so this needs neither Proton nor a
//! display.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

struct Host {
    data: TempDir,
    chamber: String,
}

impl Host {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let cache = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cache");
        fs::create_dir_all(&cache).unwrap();
        // In the home directory, because the sandbox hides `/tmp`.
        let data = tempfile::Builder::new()
            .prefix("penning-test-")
            .tempdir_in(cache)
            .unwrap();
        let proton = data.path().join("penning/proton/test");
        fs::create_dir_all(&proton).unwrap();
        fs::write(proton.join("proton"), "").unwrap();
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let chamber = format!("test-{}-{number}", std::process::id());
        let host = Self { data, chamber };
        host.succeeds("create", &[]);
        host
    }

    fn penning(&self, action: &str, rest: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_penning"));
        command
            .env("XDG_DATA_HOME", self.data.path())
            .arg(action)
            .arg(&self.chamber)
            .args(rest)
            .stdin(Stdio::null());
        command
    }

    fn succeeds(&self, action: &str, rest: &[&str]) {
        let output = self.penning(action, rest).output().unwrap();
        assert!(output.status.success(), "{action} {rest:?}: {output:?}");
    }

    fn fails(&self, action: &str, rest: &[&str]) -> String {
        let output = self.penning(action, rest).output().unwrap();
        assert!(!output.status.success(), "{action} {rest:?}: {output:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    fn bash(&self, script: &str) -> Command {
        self.penning("exec", &["--", "bash", "-c", script])
    }

    fn output(&self, script: &str) -> Output {
        let output = self.bash(script).output().unwrap();
        eprintln!("$ {script}\n{output:?}");
        output
    }

    /// Starts `script` and waits until it has printed a line.
    fn start(&self, script: &str) -> Running {
        let mut child = self.bash(script).stdout(Stdio::piped()).spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        Running {
            child,
            line: line.trim().to_string(),
            _output: output,
        }
    }

    /// `penning run`, with [`FAKE_UMU`] instead of umu.
    fn windows(&self, program: &str) -> Command {
        self.with_umu(&["--", program])
    }

    fn with_umu(&self, rest: &[&str]) -> Command {
        // The sandbox can see the Proton folder.
        let tools = self.data.path().join("penning/proton/test");
        let umu = tools.join("umu-run");
        if !umu.exists() {
            fs::write(&umu, FAKE_UMU).unwrap();
            fs::set_permissions(&umu, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
        let mut command = self.penning("run", rest);
        command.env("PATH", path);
        command
    }

    fn prefix(&self) -> PathBuf {
        let chambers = self.data.path().join("penning/chambers");
        chambers.join(&self.chamber).join("prefix")
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.penning("stop", &[]).stderr(Stdio::null()).status();
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            for kind in ["sock", "lock", "bus", "wayland", "log", "winetricks.log"] {
                let file = PathBuf::from(&dir).join(format!("penning/{}.{kind}", self.chamber));
                let _ = fs::remove_file(file);
            }
        }
    }
}

struct Running {
    child: Child,
    line: String,
    /// Kept open, so the program can keep writing.
    _output: BufReader<ChildStdout>,
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

const NAMESPACE: &str = "readlink /proc/self/ns/pid";

#[test]
fn output_and_exit_code_come_back() {
    let host = Host::new();
    let output = host.output("echo out; echo err >&2; exit 7");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(text(&output), "out");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
    assert_eq!(host.output("kill -KILL $$").status.code(), Some(137));
}

/// Stands in for umu. Logs when a session opens and when it's told to close,
/// and runs everything else with bash.
const FAKE_UMU: &str = r#"#!/usr/bin/env bash
case "$*" in
*penning-ready*)
    echo open >>"$WINEPREFIX/session"
    env >"$WINEPREFIX/session-variables"
    echo penning-ready
    read -r <>/tmp/.penning-session
    echo closed >>"$WINEPREFIX/session" ;;
winetricks*) exec bash "$PROTONPATH/winetricks" "${@:2}" ;;
?:*)
    env >"$WINEPREFIX/variables"
    { ls; [ ! -w . ] || echo writable; } >"$WINEPREFIX/folder"
    echo "$PWD $1"
    # `game.exe --wait` runs until it is stopped.
    [ "$2" != --wait ] || exec sleep 600 ;;
*) exec "$@" ;;
esac
"#;

#[test]
fn windows_programs_share_a_session_that_none_of_them_owns() {
    let host = Host::new();
    let run = |script: &str| host.with_umu(&["--", "bash", "-c", script]);
    let session = || fs::read_to_string(host.prefix().join("session")).unwrap_or_default();

    let mut first = run("touch $WINEPREFIX/first; exec sleep 600")
        .spawn()
        .unwrap();
    eventually("the first program runs", || {
        host.prefix().join("first").exists()
    });
    let mut second =
        run("touch $WINEPREFIX/second; until [ -e $WINEPREFIX/done ]; do sleep .1; done; exit 5")
            .spawn()
            .unwrap();
    eventually("the second program runs", || {
        host.prefix().join("second").exists()
    });
    first.kill().unwrap();
    first.wait().unwrap();
    let third = run("exit 6").status().unwrap();
    assert_eq!(third.code(), Some(6));
    assert_eq!(session(), "open\n");

    fs::write(host.prefix().join("done"), "").unwrap();
    assert_eq!(second.wait().unwrap().code(), Some(5));
    eventually("the session closes", || session() == "open\nclosed\n");
}

#[test]
fn programs_start_in_their_folder_under_a_windows_path() {
    let host = Host::new();
    let folder = host.prefix().join("drive_c/Some Game");
    fs::create_dir_all(&folder).unwrap();
    let program = folder.join("game.exe");
    fs::write(&program, "").unwrap();
    let output = host.windows(program.to_str().unwrap()).output().unwrap();
    let expected = format!(r"{} C:\Some Game\game.exe", folder.display());
    assert_eq!(text(&output), expected, "{output:?}");
}

#[test]
fn files_are_lent_until_the_chamber_closes() {
    let host = Host::new();
    let root = fs::canonicalize(host.data.path()).unwrap();
    let downloads = root.join("downloads");
    fs::create_dir(&downloads).unwrap();
    let setup = downloads.join("setup.exe");
    fs::write(&setup, "").unwrap();
    fs::write(downloads.join("setup.bin"), "").unwrap();
    let setup = setup.to_str().unwrap();
    let folder = || fs::read_to_string(host.prefix().join("folder")).unwrap_or_default();

    // A running chamber can't be lent anything.
    let mut other = host.start("echo; exec sleep 600");
    let output = host.windows(setup).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("already running"));
    host.succeeds("stop", &[]);
    let _ = other.child.wait();

    // Other programs can join a chamber that was lent a file.
    let mut installer = host.with_umu(&["--", setup, "--wait"]).spawn().unwrap();
    eventually("the installer runs", || {
        folder() == "setup.bin\nsetup.exe\n"
    });
    let look = format!("[ -e '{setup}' ]");
    assert!(host.output(&look).status.success());
    host.succeeds("stop", &[]);
    let _ = installer.wait();
    assert!(!host.output(&look).status.success());

    // This folder also contains Penning's own data.
    let alone = root.join("alone.exe");
    fs::write(&alone, "").unwrap();
    let output = host.windows(alone.to_str().unwrap()).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(folder().contains("alone.exe") && !folder().contains("downloads"));
}

/// Stands in for gamescope and picks its display the same way.
const FAKE_GAMESCOPE: &str = r#"#!/usr/bin/env bash
number=0
while [ -e /tmp/.X$number-lock ]; do number=$((number + 1)); done
until [ "$1" = -- ]; do shift; done
DISPLAY=:$number exec "${@:2}"
"#;

#[test]
fn gamescope_leaves_the_displays_of_the_session_alone() {
    let host = Host::new();
    let tools = host.data.path().join("penning/proton/test");
    let gamescope = tools.join("gamescope");
    fs::write(&gamescope, FAKE_GAMESCOPE).unwrap();
    fs::set_permissions(&gamescope, fs::Permissions::from_mode(0o755)).unwrap();
    host.succeeds("set", &["--gamescope", "on"]);
    let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
    let mut command = host.bash("echo $DISPLAY");
    let output = command.env("PATH", path).output().unwrap();
    assert_eq!(text(&output), ":10", "{output:?}");
}

#[test]
fn abstract_sockets_of_the_host_are_out_of_reach() {
    let host = Host::new();
    let name = format!("penning-{}", host.chamber);
    let address = SocketAddr::from_abstract_name(&name).unwrap();
    let _listener = UnixListener::bind_addr(&address).unwrap();
    // The chamber's own sockets still have to work, because gamescope's X
    // server uses one.
    let script = format!(
        "import socket
def reach(name):
    try: socket.socket(socket.AF_UNIX).connect(chr(0) + name)
    except PermissionError: return 'refused'
    return 'reached'
own = socket.socket(socket.AF_UNIX)
own.bind(chr(0) + '{name}-own')
own.listen()
print(reach('{name}-own'), reach('{name}'))"
    );
    let mut command = host.penning("exec", &["--", "python3", "-c", &script]);
    let output = command.output().unwrap();
    let log = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
        .join(format!("penning/{}.log", host.chamber));
    if fs::read_to_string(log).unwrap().contains("too old") {
        return;
    }
    assert_eq!(text(&output), "reached refused", "{output:?}");

    // Landlock can block mounting, which Proton's container needs.
    let mount = ["--", "bwrap", "--dev-bind", "/", "/", "--tmpfs", "/tmp"];
    host.succeeds("exec", &[&mount[..], &["true"]].concat());
}

#[test]
fn voices_are_offered_if_installed() {
    let host = Host::new();
    let voices = host.data.path().join("penning/voices");
    fs::create_dir_all(&voices).unwrap();
    fs::write(voices.join("model"), "voice").unwrap();
    let script = "cat $PROTON_VOICE_FILES/model && ! touch $PROTON_VOICE_FILES/model";
    let output = host.output(script);
    assert!(output.status.success());
    assert_eq!(text(&output), "voice");
}

#[test]
fn the_bus_is_only_good_for_tray_icons() {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    let host = Host::new();
    let bus = "busctl --user --timeout=5";
    let works = |script: String| host.output(&script).status.success();
    let dbus = "org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus";
    assert!(works(format!("{bus} call {dbus} GetId")));
    assert!(!works(format!("{bus} --no-legend list | grep -q systemd1")));
    let start =
        "org.freedesktop.systemd1 /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager";
    assert!(!works(format!("{bus} call {start} GetDefaultTarget")));
    // Even the tray's own service only answers registrations.
    let tray = "org.kde.StatusNotifierWatcher /StatusNotifierWatcher";
    assert!(!works(format!("{bus} introspect {tray}")));

    assert!(host.penning("stop", &[]).status().is_ok());
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    let socket = runtime.join(format!("penning/{}.bus", host.chamber));
    eventually("the proxy ends with the chamber", || {
        std::os::unix::net::UnixStream::connect(&socket).is_err()
    });
}

#[test]
fn saved_programs_run_by_name() {
    let host = Host::new();
    let folder = host.prefix().join("drive_c/Some Game");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("Game.exe"), "").unwrap();
    assert!(host.fails("run", &[]).contains("no saved programs"));
    host.succeeds("add", &["Game", r"c:\some game\game.exe"]);
    let path = folder.join("Game.exe");
    host.succeeds("add", &["Editor", path.to_str().unwrap(), "--edit"]);
    assert!(
        host.fails("add", &["game", r"C:\Some Game\Game.exe"])
            .contains("already")
    );
    assert!(
        host.fails("add", &["Gone", r"C:\gone.exe"])
            .contains("gone.exe")
    );

    let expected = format!(r"{} C:\Some Game\Game.exe", folder.display());
    let output = host.with_umu(&["GAME"]).output().unwrap();
    assert_eq!(text(&output), expected, "{output:?}");
    assert!(host.fails("run", &[]).contains("Game, Editor"));
    host.succeeds("remove", &["Editor"]);
    let output = host.with_umu(&[]).output().unwrap();
    assert_eq!(text(&output), expected, "{output:?}");
}

#[test]
fn detached_programs_go_on_and_are_stopped_by_name() {
    let host = Host::new();
    fs::create_dir_all(host.prefix().join("drive_c")).unwrap();
    fs::write(host.prefix().join("drive_c/game.exe"), "").unwrap();
    for name in ["One", "Two"] {
        host.succeeds("add", &[name, r"C:\game.exe", "--wait"]);
    }
    let running = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_penning"));
        command.env("XDG_DATA_HOME", host.data.path()).arg("list");
        let list = text(&command.output().unwrap());
        let programs = list.lines().skip(1).filter(|l| l.contains("(running)"));
        programs.count()
    };
    assert_eq!(running(), 0);
    assert!(host.fails("stop", &["one"]).contains("not running"));
    for name in ["One", "Two"] {
        // A detached program must not hold on to the command's output.
        let output = host.with_umu(&[name, "--detach"]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(text(&output), "");
    }
    assert_eq!(running(), 2);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(running(), 2);
    host.succeeds("stop", &["one"]);
    eventually("only one is left", || running() == 1);
    host.succeeds("stop", &["Two"]);
    eventually("none is left", || running() == 0);
}

#[test]
fn a_game_is_counted_even_if_something_else_started_it() {
    let host = Host::new();
    let folder = host.prefix().join("drive_c/Games/One");
    fs::create_dir_all(folder.join("bin")).unwrap();
    // The kernel shows which file a process is running, whatever kind of
    // program it is.
    let bash = host.output("readlink -f $(command -v bash)");
    fs::copy(text(&bash), folder.join("bin/Game.exe")).unwrap();
    fs::write(folder.join("Start.exe"), "").unwrap();
    host.succeeds("add", &["Game", r"C:\Games\One\bin\Game.exe"]);
    host.succeeds("add", &["Launcher", r"C:\Games\One\Start.exe"]);
    let run = "drive_c/Games/One/bin/Game.exe -c 'sleep 6; :'";
    let play = || {
        assert!(host.output(run).status.success());
        let file = host.prefix().with_file_name("playing.json");
        let read = || fs::read_to_string(&file).unwrap_or_default();
        eventually("the time is saved", || read().contains(r"bin\\game.exe"));
        read()
    };
    let times = play();
    assert!(!times.contains("start.exe"), "{times}");
    eventually("the chamber closes", || {
        let stop = host.penning("stop", &[]).output().unwrap();
        String::from_utf8_lossy(&stop.stderr).contains("is not running")
    });
    // The next run is added to it.
    play();
    let totals = host.prefix().with_file_name("played.json");
    assert!(
        fs::read_to_string(totals)
            .unwrap()
            .contains(r"bin\\game.exe")
    );
}

#[test]
fn winetricks_gets_the_chamber_for_itself() {
    let host = Host::new();
    let winetricks = |script: &str| {
        // The umu stand-in runs the verbs it gets.
        let tools = host.data.path().join("penning/proton/test");
        fs::write(tools.join("winetricks"), script).unwrap();
        let path = host
            .with_umu(&[])
            .get_envs()
            .find(|(k, _)| *k == "PATH")
            .unwrap()
            .1
            .unwrap()
            .to_owned();
        let mut command = host.penning("winetricks", &["corefonts"]);
        command.env("PATH", path);
        command
    };
    let script =
        "touch started; echo $1 $PROTON_VERB; until [ -e done ]; do sleep .1; done; exit 3";

    let mut other = host.start("echo up; exec sleep 600");
    let output = winetricks(script).output().unwrap();
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("close the chamber"),
        "{output:?}"
    );
    other.child.kill().unwrap();
    other.child.wait().unwrap();
    assert!(host.penning("stop", &[]).status().is_ok());

    let running = winetricks(script).stdout(Stdio::piped()).spawn().unwrap();
    eventually("winetricks runs", || host.prefix().join("started").exists());
    assert!(
        host.fails("exec", &["true"])
            .contains("Winetricks is running")
    );
    fs::write(host.prefix().join("done"), "").unwrap();
    let output = running.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(text(&output), "corefonts waitforexitandrun");
    assert!(!host.prefix().join("session").exists());
    assert!(host.output("true").status.success());
}

#[test]
fn a_programs_options_are_its_own() {
    let host = Host::new();
    fs::create_dir_all(host.prefix().join("drive_c")).unwrap();
    fs::write(host.prefix().join("drive_c/game.exe"), "").unwrap();
    host.succeeds("add", &["Game", r"C:\game.exe"]);
    host.succeeds("set", &["--hdr", "on", "--log", "on"]);
    host.succeeds(
        "override",
        &["game", "--hdr", "off", "--direct3d", "wined3d"],
    );
    let has = |file: &str, line: &str| {
        let variables = fs::read_to_string(host.prefix().join(file)).unwrap();
        variables.lines().any(|l| l == line)
    };
    let run = || {
        let output = host.with_umu(&["Game"]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };

    run();
    assert!(has("variables", "PROTON_ENABLE_HDR=0"));
    assert!(has("variables", "PROTON_LOG=1"));
    assert!(has("variables", "PROTON_USE_WINED3D=1"));
    // The session belongs to the chamber, no matter which program opened it.
    assert!(has("session-variables", "PROTON_ENABLE_HDR=1"));
    assert!(!has("session-variables", "PROTON_USE_WINED3D=1"));

    host.succeeds("override", &["game", "--hdr", "default"]);
    run();
    assert!(has("variables", "PROTON_ENABLE_HDR=1"));
}

#[test]
fn upscalers_are_set_up_for_the_programs_that_want_them() {
    let host = Host::new();
    fs::create_dir_all(host.prefix().join("drive_c")).unwrap();
    fs::write(host.prefix().join("drive_c/game.exe"), "").unwrap();
    host.succeeds("add", &["Game", r"C:\game.exe"]);
    let run = || {
        let output = host.with_umu(&["Game"]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let variables = fs::read_to_string(host.prefix().join("variables")).unwrap();
        let set = variables
            .lines()
            .find(|line| line.starts_with("UPSCALERS="));
        set.map(str::to_string)
    };
    let fixes = host.data.path().join("penning/proton/test/protonfixes");
    fs::create_dir(&fixes).unwrap();
    let module = "def setup_upscalers(wanted, env, data, prefix):
    env['UPSCALERS'] = ' '.join(sorted(wanted))\n";
    fs::write(fixes.join("upscalers.py"), module).unwrap();
    assert_eq!(run(), None);
    host.succeeds("override", &["game", "--fsr4", "on", "--xess", "off"]);
    assert_eq!(run().as_deref(), Some("UPSCALERS=fsr4 mlfg"));
    // The game still runs if a Proton version does this differently.
    fs::write(fixes.join("upscalers.py"), "").unwrap();
    assert_eq!(run(), None);
}

#[test]
fn chambers_are_deleted_only_if_meant() {
    let host = Host::new();
    let folder = host.prefix().with_file_name("");
    let delete = |answer: &str| {
        let mut command = host.penning("delete", &[]);
        let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
        let answer = format!("{answer}\n");
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), answer.as_bytes()).unwrap();
        child.wait().unwrap().success()
    };
    let outside = host.data.path().join("precious");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "").unwrap();
    let mut running = host.start("echo up; exec sleep 600");
    std::os::unix::fs::symlink(&outside, host.prefix().join("link")).unwrap();
    assert!(!delete(&host.chamber));
    running.child.kill().unwrap();
    running.child.wait().unwrap();
    assert!(host.penning("stop", &[]).status().is_ok());
    assert!(!delete("yes"));
    assert!(folder.join("chamber.toml").exists());
    assert!(delete(&host.chamber));
    assert!(outside.join("file").exists());
    assert_eq!(fs::read_dir(folder.parent().unwrap()).unwrap().count(), 0);
}

#[test]
fn a_chamber_cannot_change_its_own_settings() {
    let host = Host::new();
    let output = host.output("ls -A ..; ! ls ../chamber.toml && ! touch ../chamber.toml/x");
    assert_eq!(text(&output), "prefix");
}

#[test]
fn a_chamber_has_to_be_created_first() {
    let mut host = Host::new();
    host.chamber.push_str("-other");
    assert!(host.fails("exec", &["true"]).contains("penning create"));
}

#[test]
fn a_chamber_can_have_any_name() {
    let mut host = Host::new();
    host.chamber = "My Battle.net!".into();
    host.succeeds("create", &["--network", "off"]);
    assert!(host.fails("create", &[]).contains("My Battle.net!"));
    let chambers = host.data.path().join("penning/chambers");
    assert!(chambers.join("My-Battle-net/chamber.toml").exists());
    host.succeeds("set", &["--network", "on"]);
    let mut list = Command::new(env!("CARGO_BIN_EXE_penning"));
    list.env("XDG_DATA_HOME", host.data.path()).arg("list");
    assert!(text(&list.output().unwrap()).contains("My Battle.net!"));
}

#[test]
fn a_second_program_joins_the_first_and_outlives_it() {
    let host = Host::new();
    let mut first = host.start(&format!("{NAMESPACE}; touch /tmp/shared; exec sleep 600"));
    let mut second = host.start(&format!(
        "{NAMESPACE}; until [ -e done ]; do sleep .1; done"
    ));
    assert!(first.line.starts_with("pid:["));
    assert_eq!(first.line, second.line);
    assert!(host.output("[ -e /tmp/shared ]").status.success());

    // Like pressing Ctrl+C on the first one.
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    eventually("the first program is stopped", || {
        // In brackets, so the search doesn't find its own command line.
        host.output("! grep -l '[6]00' /proc/[0-9]*/cmdline")
            .status
            .success()
    });
    assert!(second.child.try_wait().unwrap().is_none());
    fs::write(host.prefix().join("done"), "").unwrap();
    assert!(second.child.wait().unwrap().success());
}

#[test]
fn simultaneous_starts_share_one_sandbox() {
    let host = Host::new();
    let mut commands: Vec<_> = (0..12)
        .map(|_| {
            host.bash(&format!("{NAMESPACE}; sleep 2"))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .map(|output| {
            assert!(output.status.success(), "{output:?}");
            text(&output)
        })
        .collect();
    commands.dedup();
    assert_eq!(commands.len(), 1, "{commands:?}");
}

#[test]
fn a_chamber_can_be_restarted_at_once() {
    let host = Host::new();
    for round in 0..15 {
        assert_eq!(
            text(&host.output(&format!("echo {round}"))),
            round.to_string()
        );
    }
}

#[test]
fn a_running_chamber_refuses_other_settings() {
    let host = Host::new();
    let _first = host.start("echo up; exec sleep 600");
    host.succeeds("set", &["--network", "off"]);
    let message = host.fails("exec", &["--", "true"]);
    assert!(message.contains("network access"), "{message}");
}

#[test]
fn stopping_ends_everything_and_frees_the_chamber() {
    let host = Host::new();
    let mut first = host.start("echo up; exec sleep 600");
    let mut second = host.start("echo up; exec sleep 600");
    assert!(host.penning("stop", &[]).status().unwrap().success());
    assert!(!first.child.wait().unwrap().success());
    assert!(!second.child.wait().unwrap().success());
    assert!(host.output("true").status.success());
    eventually("the chamber is no longer running", || {
        let stop = host.penning("stop", &[]).output().unwrap();
        String::from_utf8_lossy(&stop.stderr).contains("is not running")
    });
}

#[test]
fn what_is_left_behind_gets_to_save_before_the_chamber_closes() {
    let host = Host::new();
    // Behaves like a wineserver: detached, and saves when it's asked to exit.
    let script = "setsid bash -c 'trap \"echo saved > state; exit\" TERM
                  while :; do sleep .1; done' >/dev/null 2>&1 & sleep .3";
    let begun = Instant::now();
    assert!(host.output(script).status.success());
    // Neither the program nor its output waits for the chamber to close.
    assert!(begun.elapsed() < Duration::from_secs(5));
    let state = host.prefix().join("state");
    assert!(!state.exists());
    eventually("the state is saved", || {
        fs::read_to_string(&state).is_ok_and(|s| s == "saved\n")
    });
}

#[test]
fn programs_cannot_look_into_the_supervisor() {
    let host = Host::new();
    let output = host.output("tr '\\0' ' ' </proc/$PPID/cmdline; ls /proc/$PPID/fd");
    assert!(text(&output).starts_with("/run/penning/supervisor supervise"));
    assert!(!output.status.success(), "{output:?}");
}

#[test]
fn programs_do_not_get_the_supervisors_socket() {
    let host = Host::new();
    let output = host.output("ls -l /proc/self/fd; ls $XDG_RUNTIME_DIR");
    assert!(output.status.success());
    let listing = text(&output);
    assert!(!listing.contains("socket:"), "{listing}");
    assert!(!listing.contains("penning"), "{listing}");
}

#[test]
fn a_sandbox_that_cannot_start_is_reported() {
    let host = Host::new();
    let tools = host.data.path().join("tools");
    fs::create_dir(&tools).unwrap();
    fs::write(
        tools.join("bwrap"),
        "#!/bin/sh\necho no namespaces >&2\nexit 1\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(tools.join("bwrap")).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    fs::set_permissions(tools.join("bwrap"), permissions).unwrap();
    let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
    let begun = Instant::now();
    let output = host.bash("true").env("PATH", path).output().unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("did not start: no namespaces"),
        "{message}"
    );
    assert!(begun.elapsed() < Duration::from_secs(5));
}
