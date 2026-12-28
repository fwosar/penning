use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};

use crate::config::title;
use crate::launch::{Launch, confine};
use crate::paths::{Paths, Runtime, tool, wayland_socket};
pub use crate::protocol::Running;
use crate::protocol::{Message, Reply, Settings, Streams, receive, send, send_streams};
use crate::{Context, Error, Result};
use crate::{gamemode, launcher, played, tray, wayland};

/// File descriptors the sandbox inherits, besides the seccomp filter.
pub(crate) const LISTENER_FD: i32 = 4;
const LOCK_FD: i32 = 5;
pub(crate) const BUS_FD: i32 = 6;
pub(crate) const PLAYED_FD: i32 = 7;
pub(crate) const WAYLAND_FD: i32 = 8;
pub(crate) const DESKTOP_FD: i32 = 9;

pub(crate) const SUPERVISOR: &str = "/run/penning/supervisor";

/// Not a valid chamber name.
const DELETED_PREFIX: &str = ".deleted-";

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

/// Returns the exit code, or 0 as soon as a detached program is running.
pub fn run(paths: &Paths, launch: &Launch) -> Result<i32> {
    let streams = if launch.detached {
        Streams::Null
    } else {
        Streams::Own
    };
    run_with(paths, launch, &streams, !launch.detached)
}

/// Like [`run`], but writes the output to a file and always waits for the exit
/// code.
pub(crate) fn run_logged(paths: &Paths, launch: &Launch, log: &Path) -> Result<i32> {
    let file = File::create(log).context(|| format!("creating {}", log.display()))?;
    run_with(paths, launch, &Streams::Log(file), true)
}

fn run_with(paths: &Paths, launch: &Launch, streams: &Streams, wait: bool) -> Result<i32> {
    let runtime = paths.runtime(&launch.chamber)?;
    let request = launch.request(paths)?;
    let settings = request.settings.clone();
    let lent = request.lent.clone();
    let message = Message::Run(Box::new(request));
    let begun = |pid| {
        if launch.options().gamemode == Some(true)
            && let Err(error) = gamemode::register(&runtime.unit, pid)
        {
            // Not fatal, the program runs fine without it.
            eprintln!("penning: {error}");
        }
    };
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    let mut started: Option<Child> = None;
    loop {
        if let Ok(stream) = UnixStream::connect(&runtime.socket)
            && let Some(code) = ask(&stream, &message, streams, wait, &begun)?
        {
            if let Some(child) = started {
                reap(child);
            }
            return Ok(code);
        }
        // Nobody is listening, or the chamber shut down before it answered.
        if let Some(lock) = try_lock(&runtime)? {
            // If we started it, it has exited by now. Only try again if it
            // didn't fail.
            if let Some(mut child) = started.take() {
                let status = child.wait().context(|| "waiting for the chamber".into())?;
                if !status.success() {
                    let log = fs::read_to_string(&runtime.log).unwrap_or_default();
                    let reason = log.lines().last().map_or(status.to_string(), printable);
                    return Err(Error::NotStarted(reason));
                }
            }
            started = Some(start(
                paths,
                launch,
                &settings,
                lent.as_deref(),
                &runtime,
                lock,
            )?);
        } else if Instant::now() >= deadline {
            return Err(Error::NotStarted(
                "another start or shutdown of it is stuck".into(),
            ));
        } else {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

pub fn is_running(paths: &Paths, chamber: &str) -> Result<bool> {
    let runtime = paths.runtime(chamber)?;
    Ok(runtime.lock.exists() && try_lock(&runtime)?.is_none())
}

pub fn delete(paths: &Paths, chamber: &str) -> Result<()> {
    let folder = paths.chamber(chamber)?;
    if !folder.is_dir() {
        return Err(Error::NoChamber(chamber.into()));
    }
    let runtime = paths.runtime(chamber)?;
    let Some(_lock) = try_lock(&runtime)? else {
        return Err(Error::Refused(format!(
            "{} is running",
            title(paths, chamber)
        )));
    };
    // Rename it first, so it disappears right away even if deleting is slow or
    // fails.
    let parent = folder.parent().expect("chambers are in a folder");
    let doomed = tempfile::Builder::new()
        .prefix(DELETED_PREFIX)
        .tempdir_in(parent)
        .context(|| format!("deleting {}", folder.display()))?;
    fs::rename(&folder, doomed.path().join(chamber))
        .context(|| format!("deleting {}", folder.display()))?;
    launcher::remove(paths, chamber)?;
    // Also cleans up after earlier deletions that were interrupted.
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(DELETED_PREFIX)
        {
            fs::remove_dir_all(entry.path())
                .context(|| format!("deleting {}", entry.path().display()))?;
        }
    }
    Ok(())
}

pub fn stop(paths: &Paths, chamber: &str) -> Result<()> {
    let runtime = paths.runtime(chamber)?;
    if try_lock(&runtime)?.is_some() {
        return Err(Error::Refused(format!(
            "{} is not running",
            title(paths, chamber)
        )));
    }
    let status = Command::new(tool("systemctl")?)
        .args(["--user", "stop", &runtime.unit])
        .status()
        .context(|| "running systemctl".into())?;
    if !status.success() {
        return Err(Error::Refused(format!(
            "{} could not be stopped",
            title(paths, chamber)
        )));
    }
    Ok(())
}

pub fn running(paths: &Paths, chamber: &str) -> Result<Running> {
    match tell(paths, chamber, &Message::List)? {
        Some(Reply::Running(running)) => Ok(running),
        _ => Ok(Running::default()),
    }
}

pub fn stop_program(paths: &Paths, chamber: &str, name: &str) -> Result<()> {
    tell(paths, chamber, &Message::Stop(name.into())).map(|_| ())
}

/// Returns `None` if the chamber isn't running.
fn tell(paths: &Paths, chamber: &str, message: &Message) -> Result<Option<Reply>> {
    let runtime = paths.runtime(chamber)?;
    let Ok(stream) = UnixStream::connect(&runtime.socket) else {
        return Ok(None);
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .and_then(|()| send_streams(&stream, &Streams::Null))
        .and_then(|()| send(&stream, message))
        .and_then(|()| receive(&mut BufReader::new(&stream)))
        .context(|| "talking to the chamber".into())
}

/// Without this, a chamber that outlives its first program would stay a zombie
/// until the window is closed.
fn reap(mut child: Child) {
    thread::spawn(move || child.wait());
}

/// Returns `None` if the chamber shut down before it accepted the program.
fn ask(
    stream: &UnixStream,
    message: &Message,
    streams: &Streams,
    wait: bool,
    begun: &dyn Fn(i32),
) -> Result<Option<i32>> {
    if send_streams(stream, streams)
        .and_then(|()| send(stream, message))
        .is_err()
    {
        return Ok(None);
    }
    let mut reader = BufReader::new(stream);
    match receive(&mut reader) {
        Ok(Some(Reply::Started(pid))) => {
            begun(pid);
            if !wait {
                return Ok(Some(0));
            }
        }
        Ok(Some(Reply::Refused(reason))) => return Err(Error::Refused(printable(&reason))),
        Ok(Some(Reply::Hidden(file))) => return Err(Error::Hidden(file)),
        Ok(Some(_)) => return Err(Error::Closed),
        Ok(None) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => return Ok(None),
        Err(e) => return Err(e).context(|| "talking to the chamber".into()),
    }
    match receive(&mut reader) {
        Ok(Some(Reply::Exited(code))) => Ok(Some(code)),
        _ => Err(Error::Closed),
    }
}

/// Strips control characters. This text ends up on a terminal and could contain
/// escape sequences.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Takes the lock that marks a chamber as running. bubblewrap holds it until
/// the last process in the sandbox has exited, so if we get it, nothing is
/// using the prefix.
fn try_lock(runtime: &Runtime) -> Result<Option<File>> {
    let context = || format!("locking {}", runtime.lock.display());
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&runtime.lock)
        .context(context)?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(io::Error::from(e)).context(context),
    }
}

fn start(
    paths: &Paths,
    launch: &Launch,
    settings: &Settings,
    lent: Option<&Path>,
    runtime: &Runtime,
    lock: File,
) -> Result<Child> {
    let mut sandbox = launch.sandbox(paths, settings)?;
    if let Some(lent) = lent {
        sandbox.bind(lent, lent, false);
    }
    let own = std::env::current_exe().context(|| "finding Penning's executable".into())?;
    sandbox.bind(&own, SUPERVISOR.as_ref(), false);

    // The bus stays up as long as someone holds this pipe, which is the
    // supervisor's job.
    let bus = match std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        Ok(address) => {
            let alive = tray::serve(&address, &runtime.bus)?;
            sandbox.bus(&runtime.bus);
            alive
        }
        // No session bus means no tray either.
        Err(_) => io::pipe().context(|| "creating a pipe".into())?.0,
    };

    let desktop = wayland_socket()?;
    let mut restricted = None;
    if let Some(desktop) = &desktop {
        restricted = wayland::restrict(&runtime.wayland, &launch.chamber)?;
        sandbox.wayland(match restricted {
            Some(_) => &runtime.wayland,
            None => desktop,
        });
    }

    // We hold the lock, so any socket that's still there is stale.
    match fs::remove_file(&runtime.socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).context(|| format!("removing {}", runtime.socket.display()));
        }
        _ => {}
    }
    let listener = UnixListener::bind(&runtime.socket)
        .context(|| format!("creating {}", runtime.socket.display()))?;

    // Don't refuse to start a game just because its play time can't be
    // recorded.
    let played = played::begin(paths, &launch.chamber).or_else(|error| {
        eprintln!("penning: play time is not counted: {error}");
        File::options()
            .write(true)
            .open("/dev/null")
            .context(|| "opening /dev/null".into())
    })?;

    let encoded = serde_json::to_string(settings).expect("settings are plain data");
    let mut program: Vec<OsString> = [SUPERVISOR, "supervise", &encoded].map(Into::into).into();
    if let Some(gamescope) = &settings.gamescope {
        program.extend(gamescope.command()?);
        program.extend([SUPERVISOR, "display"].map(Into::into));
    }
    // Don't use our own stderr. The chamber can outlive us, and anyone reading
    // our stderr would then wait for the chamber too.
    let log =
        File::create(&runtime.log).context(|| format!("creating {}", runtime.log.display()))?;
    let mut inherited = vec![
        (OwnedFd::from(listener), LISTENER_FD),
        (lock.into(), LOCK_FD),
        (bus.into(), BUS_FD),
        (played.into(), PLAYED_FD),
    ];
    // The restricted socket stays up as long as the supervisor holds this.
    if let Some(alive) = restricted {
        inherited.push((alive.into(), WAYLAND_FD));
    }
    if settings.pastes()
        && let Some(desktop) = desktop
    {
        let connection = UnixStream::connect(&desktop)
            .context(|| format!("connecting to {}", desktop.display()))?;
        inherited.push((connection.into(), DESKTOP_FD));
    }
    let mut command = confine(&sandbox, &runtime.unit, Some(LOCK_FD), inherited, &program)?;
    command
        // Other programs can join, so the chamber may outlive this process. It
        // also shouldn't receive our Ctrl+C.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .context(|| "running systemd-run".into())
    // Dropping `command` closes our copies of the descriptors.
}
