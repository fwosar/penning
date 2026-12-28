//! The sandbox lives exactly as long as this process. It exits once all
//! programs it started are gone and Wine has shut down.
//!
//! For Windows programs, it also keeps a Wine session open that doesn't belong
//! to any of them. That way each one can exit or be killed without taking down
//! the wineserver and desktop the others are using. Gamescope is started here
//! too, because it closes the descriptors its own children would inherit.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{CWD, Mode, mkfifoat};
use rustix::process::{
    DumpableBehavior, Pid, Signal, WaitId, WaitIdOptions, kill_process, kill_process_group,
    set_dumpable_behavior, waitid,
};

use crate::chamber::{BUS_FD, DESKTOP_FD, LISTENER_FD, PLAYED_FD, SUPERVISOR, WAYLAND_FD};
use crate::clipboard::{self, Desktop};
use crate::landlock::scope_sockets;
use crate::played::Recorder;
use crate::protocol::{
    Message, READY, Reply, Request, Running, SESSION_PIPE, Settings, receive, receive_streams, send,
};
use crate::{Context, Result};

/// The number of X displays, counted from 0, that gamescope must not use.
///
/// X servers also listen on an abstract socket, which the sandbox shares with
/// the host if it has network access. Gamescope can't see the lock of the
/// session's display, so it would take the same number, and programs on the
/// host would open their windows in it.
const SESSION_DISPLAYS: i32 = 10;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const FIRST_PROGRAM_TIMEOUT: Duration = Duration::from_secs(10);
/// Wine saves the registry before it exits.
const WINE_EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Does this process's job if it was started inside a chamber. A chamber runs
/// the same executable that started it, so each of Penning's executables has to
/// call this first.
pub fn intercept() -> Option<Result<()>> {
    let arguments: Vec<String> = env::args_os()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        // SAFETY: only a chamber has an executable by this name. Penning started
        // it with these descriptors, and nothing has touched them.
        [SUPERVISOR, "supervise", settings, display @ ..] => {
            Some(unsafe { supervise(settings, display) })
        }
        [SUPERVISOR, "display"] => Some(hold_display()),
        _ => None,
    }
}

/// Runs the supervisor with the settings and the socket Penning passed to it.
///
/// # Safety
///
/// Must only be called in a process started by [`crate::chamber::run`], before
/// anything else opens or uses descriptors.
unsafe fn supervise(settings: &str, display: &[&str]) -> Result<()> {
    // This only applies to this thread and its children, so it has to happen
    // before any other thread is started.
    if !scope_sockets().context(|| "closing off the host's sockets".into())? {
        eprintln!("supervisor: the kernel is too old to close off the host's abstract sockets");
    }
    let settings = serde_json::from_str(settings)
        .map_err(io::Error::from)
        .context(|| "reading the chamber's settings".into())?;
    // Programs in the chamber run as the same user. Without this, they could
    // take descriptors from this process where the kernel lets them debug it.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(io::Error::from)
        .context(|| "protecting the supervisor".into())?;
    // The chamber's bus and Wayland socket shut down once these are closed.
    // SAFETY: the parent passes pipes under these numbers, and the second one
    // only if there is such a socket.
    let _bus = unsafe { inherit(BUS_FD) }.context(|| "holding the bus".into())?;
    let _wayland = unsafe { inherit(WAYLAND_FD) }.ok();
    // SAFETY: the parent passes a file under this number.
    let played = unsafe { inherit(PLAYED_FD) }.context(|| "holding the play time".into())?;
    // SAFETY: the parent passes a connection under this number if there is one
    // to use, and no other thread is running yet.
    let desktop = unsafe { inherit(DESKTOP_FD).ok().map(|fd| Desktop::connect(fd)) };
    // SAFETY: the parent passes its listening socket under this number.
    let listener = unsafe { inherit(LISTENER_FD) }.context(|| "holding the socket".into())?;
    serve(listener.into(), &settings, display, played.into(), desktop)
        .context(|| "running the supervisor".into())
}

/// Takes over a descriptor from the parent and keeps it from programs.
///
/// # Safety
///
/// Nothing else in this process may own `descriptor`.
unsafe fn inherit(descriptor: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: this only looks at the number, which may not be open.
    if unsafe { libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: it's open, and the caller promises that nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(descriptor) })
}

/// Runs as gamescope's child. Passes on the environment that gamescope sets for
/// its programs, then keeps gamescope open until the supervisor closes the
/// input.
fn hold_display() -> Result<()> {
    let variables: BTreeMap<String, String> = env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let line = serde_json::to_string(&variables).expect("variables are plain data");
    println!("{READY}{line}");
    io::copy(&mut io::stdin(), &mut io::sink())
        .map(|_| ())
        .context(|| "waiting for the supervisor".into())
}

/// Runs until the chamber is empty.
fn serve(
    listener: UnixListener,
    settings: &Settings,
    display: &[&str],
    played: File,
    desktop: Option<Desktop>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;

    let mut display = match display {
        [] => None,
        command => Some(Display::open(command)?),
    };
    if let Some(desktop) = desktop
        && let Some(number) = display.as_ref().and_then(|d| d.environment.get("DISPLAY"))
    {
        let number = number.clone();
        thread::spawn(move || {
            if let Err(error) = clipboard::share(desktop, &number) {
                eprintln!("supervisor: the desktop's clipboard is not available: {error}");
            }
        });
    }
    // Gamescope and its X server stay until the programs are gone.
    let kept = everything();
    let chamber = Arc::new(Chamber {
        settings: settings.clone(),
        running: AtomicUsize::new(0),
        served: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        programs: Mutex::default(),
        named: Mutex::default(),
        session: Mutex::new(None),
        environment: display.as_ref().map(|d| d.environment.clone()),
    });
    let prefix = env::var_os("WINEPREFIX").unwrap_or_default().into();
    let mut recorder = Recorder::new(played, prefix, settings.proton.clone());
    let deadline = Instant::now() + FIRST_PROGRAM_TIMEOUT;
    let mut patience = WINE_EXIT_TIMEOUT;
    loop {
        // Check this first, or clients that keep trying would keep the chamber
        // open.
        if chamber.closing.load(Ordering::SeqCst) && chamber.running.load(Ordering::SeqCst) == 0 {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                // Count it before the thread starts, so the chamber can't close
                // while a program is about to start.
                chamber.running.fetch_add(1, Ordering::SeqCst);
                let chamber = Arc::clone(&chamber);
                thread::spawn(move || {
                    if let Err(error) = chamber.handle(&stream) {
                        eprintln!("supervisor: {error}");
                    }
                    chamber.running.fetch_sub(1, Ordering::SeqCst);
                });
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if chamber.running.load(Ordering::SeqCst) == 0
            && (chamber.served.load(Ordering::SeqCst) || Instant::now() >= deadline)
        {
            break;
        }
        if display.as_mut().is_some_and(|d| !d.is_open()) {
            eprintln!("supervisor: gamescope was closed");
            patience = Duration::ZERO;
            break;
        }
        recorder.tick();
        thread::sleep(POLL_INTERVAL);
    }
    recorder.finish();

    // From here on, new programs have to wait until the chamber is started
    // again.
    drop(listener);
    drop(chamber.session.lock().unwrap().take());
    if !gone_within(patience, &kept) {
        for pid in remaining(&kept) {
            let _ = kill_process(pid, Signal::TERM);
        }
        // The sandbox kills whatever is still left after this.
        gone_within(STOP_TIMEOUT, &kept);
    }
    drop(display);
    Ok(())
}

struct Chamber {
    settings: Settings,
    /// Open connections. Most of them are programs.
    running: AtomicUsize,
    served: AtomicBool,
    /// Close before accepting another program.
    closing: AtomicBool,
    programs: Mutex<Programs>,
    named: Mutex<Vec<(String, Watched)>>,
    session: Mutex<Option<Session>>,
    /// The environment for programs shown in gamescope, instead of the
    /// supervisor's own.
    environment: Option<BTreeMap<String, String>>,
}

#[derive(Default)]
struct Programs {
    count: usize,
    exclusive: bool,
}

/// Counts as a running program until dropped.
struct Place<'a>(&'a Mutex<Programs>);

impl<'a> Place<'a> {
    fn take(
        programs: &'a Mutex<Programs>,
        exclusive: bool,
    ) -> std::result::Result<Self, &'static str> {
        let mut running = programs.lock().unwrap();
        if running.exclusive {
            return Err("Winetricks is running in the chamber");
        }
        if exclusive && running.count > 0 {
            return Err("close the chamber's programs before using Winetricks");
        }
        running.count += 1;
        running.exclusive = exclusive;
        Ok(Self(programs))
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut running = self.0.lock().unwrap();
        running.count -= 1;
        running.exclusive = false;
    }
}

/// Ends when dropped.
struct Session {
    process: Child,
    pipe: File,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.pipe.write_all(b"\n");
    }
}

/// Closes when dropped.
struct Display {
    process: Child,
    _input: ChildStdin,
    environment: BTreeMap<String, String>,
}

impl Display {
    fn open(command: &[&str]) -> io::Result<Self> {
        for number in 0..SESSION_DISPLAYS {
            let lock = format!("{:10}\n", std::process::id());
            fs::write(format!("/tmp/.X{number}-lock"), lock)?;
        }
        let (program, arguments) = command.split_first().expect("checked by the caller");
        let mut process = Command::new(program)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = process.stdin.take().expect("the input is a pipe");
        let line = until_ready(&mut process)
            .map_err(|e| io::Error::other(format!("gamescope did not start: {e}")))?;
        Ok(Self {
            process,
            _input: input,
            environment: serde_json::from_str(&line)?,
        })
    }

    fn is_open(&mut self) -> bool {
        matches!(self.process.try_wait(), Ok(None))
    }
}

/// Waits until `process` prints [`READY`] and returns the rest of that line.
fn until_ready(process: &mut Child) -> io::Result<String> {
    let output = process.stdout.take().expect("the output is a pipe");
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        if output.read_until(b'\n', &mut line)? == 0 {
            let status = process.wait()?;
            return Err(io::Error::other(format!("it ended early ({status})")));
        }
        let text = String::from_utf8_lossy(&line);
        if let Some((_, rest)) = text.split_once(READY) {
            let rest = rest.trim().to_string();
            // Keep reading, so the pipe doesn't fill up or break.
            thread::spawn(move || io::copy(&mut output, &mut io::sink()));
            return Ok(rest);
        }
    }
}

impl Chamber {
    fn handle(&self, stream: &UnixStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let [stdin, stdout, stderr] = receive_streams(stream)?;
        let mut reader = BufReader::new(stream);
        let Some(message) = receive::<Message>(&mut reader)? else {
            return Ok(());
        };
        stream.set_read_timeout(None)?;
        let request = match message {
            Message::Run(request) => request,
            Message::List => {
                let named = self.named.lock().unwrap();
                let running = Running {
                    programs: named.iter().map(|(name, _)| name.clone()).collect(),
                    winetricks: self.programs.lock().unwrap().exclusive,
                };
                return send(stream, &Reply::Running(running));
            }
            Message::Stop(name) => {
                let named = self.named.lock().unwrap().clone();
                for (_, program) in named.into_iter().filter(|(other, _)| *other == name) {
                    thread::spawn(move || program.stop());
                }
                return send(stream, &Reply::Stopping);
            }
        };
        let first = !self.served.swap(true, Ordering::SeqCst);
        self.run(stream, &request, first, [stdin, stdout, stderr])
    }

    fn run(
        &self,
        stream: &UnixStream,
        request: &Request,
        first: bool,
        [stdin, stdout, stderr]: [OwnedFd; 3],
    ) -> io::Result<()> {
        let refuse = |reason: String| send(stream, &Reply::Refused(reason));
        let mut wanted = request.settings.clone();
        if request.any_proton {
            wanted.proton.clone_from(&self.settings.proton);
        }
        let different = wanted.differences(&self.settings);
        if !different.is_empty() {
            return refuse(format!(
                "the chamber is already running with a different setting for: {}",
                different.join(", ")
            ));
        }
        let Some((program, arguments)) = request.program.split_first() else {
            return refuse("no program was named".into());
        };
        let _place = match Place::take(&self.programs, request.exclusive) {
            Ok(place) => place,
            Err(reason) => return refuse(reason.into()),
        };
        if let Some(file) = &request.file
            && !file.is_file()
        {
            if request.lent.is_none() || first {
                return refuse(format!(
                    "the chamber cannot see {}; share the folder with it",
                    file.display()
                ));
            }
            if self.programs.lock().unwrap().count == 1 {
                // Nothing else is running. If we don't answer, the client
                // starts the chamber again and lends it the file.
                self.closing.store(true, Ordering::SeqCst);
                return Ok(());
            }
            return send(stream, &Reply::Hidden(file.clone()));
        }
        if request.exclusive {
            // Winetricks would wait for the session to end.
            drop(self.session.lock().unwrap().take());
        }
        if let Some(session) = &request.session
            && let Err(e) = self.open_session(session, &request.session_variables)
        {
            return refuse(format!("Wine could not be started: {e}"));
        }

        let mut command = self.command(program, arguments, &request.variables);
        if let Some(directory) = request.file.as_ref().and_then(|file| file.parent()) {
            command.current_dir(directory);
        }
        let child = command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .process_group(0)
            .spawn();
        let child = match child {
            Ok(child) => child,
            Err(e) => return refuse(format!("{program} could not be started: {e}")),
        };
        let watched = Watched::new(&child);
        let _named = request
            .name
            .clone()
            .map(|name| Named::new(&self.named, name, &watched));
        let hangup = {
            let (watched, mut stream) = (watched.clone(), stream.try_clone()?);
            let detached = request.detached;
            thread::spawn(move || {
                // The client doesn't send anything else, so this returns when
                // it disconnects or when the connection is shut down below.
                let _ = stream.read(&mut [0]);
                if !detached {
                    watched.stop();
                }
            })
        };
        // If the client is already gone, the thread above stops the program.
        let _ = send(
            stream,
            &Reply::Started(watched.group.as_raw_nonzero().get()),
        );
        let status = watched.wait(child)?;
        let _ = send(stream, &Reply::Exited(exit_code(status)));
        let _ = stream.shutdown(std::net::Shutdown::Both);
        let _ = hangup.join();
        Ok(())
    }

    /// If a session is just being opened, this waits for it.
    fn open_session(
        &self,
        command: &[String],
        variables: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        let mut session = self.session.lock().unwrap();
        if let Some(open) = session.as_mut()
            && open.process.try_wait()?.is_none()
        {
            return Ok(());
        }
        let (program, arguments) = command
            .split_first()
            .ok_or_else(|| io::Error::other("no session was named"))?;
        let pipe = session_pipe()?;
        let mut process = self
            .command(program, arguments, variables)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()?;
        until_ready(&mut process)?;
        *session = Some(Session { process, pipe });
        Ok(())
    }

    fn command(
        &self,
        program: &str,
        arguments: &[String],
        variables: &BTreeMap<String, String>,
    ) -> Command {
        let mut command = Command::new(program);
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment);
        }
        command.args(arguments).envs(variables);
        command
    }
}

fn session_pipe() -> io::Result<File> {
    match fs::remove_file(SESSION_PIPE) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    mkfifoat(CWD, SESSION_PIPE, Mode::RUSR | Mode::WUSR)?;
    // Open it for reading too, so neither we nor Wine wait for the other side.
    File::options().read(true).write(true).open(SESSION_PIPE)
}

fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

/// A program's process group. It's only signalled while its leader hasn't been
/// reaped. After that, the PID could belong to another process.
#[derive(Clone)]
struct Watched {
    group: Pid,
    alive: Arc<Mutex<bool>>,
    ended: Arc<AtomicBool>,
}

impl Watched {
    fn new(child: &Child) -> Self {
        Self {
            group: Pid::from_child(child),
            alive: Arc::new(Mutex::new(true)),
            ended: Arc::new(AtomicBool::new(false)),
        }
    }

    fn wait(&self, mut child: Child) -> io::Result<ExitStatus> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        while let Err(e) = waitid(WaitId::Pid(self.group), options) {
            if e != rustix::io::Errno::INTR {
                return Err(e.into());
            }
        }
        self.ended.store(true, Ordering::SeqCst);
        let mut alive = self.alive.lock().unwrap();
        *alive = false;
        child.wait()
    }

    fn stop(&self) {
        self.signal(Signal::TERM);
        let deadline = Instant::now() + STOP_TIMEOUT;
        while Instant::now() < deadline {
            if self.ended.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(POLL_INTERVAL);
        }
        self.signal(Signal::KILL);
    }

    fn signal(&self, signal: Signal) {
        if *self.alive.lock().unwrap() {
            let _ = kill_process_group(self.group, signal);
        }
    }
}

/// Lists a program as running until dropped.
struct Named<'a> {
    list: &'a Mutex<Vec<(String, Watched)>>,
    group: Pid,
}

impl<'a> Named<'a> {
    fn new(list: &'a Mutex<Vec<(String, Watched)>>, name: String, program: &Watched) -> Self {
        list.lock().unwrap().push((name, program.clone()));
        Self {
            list,
            group: program.group,
        }
    }
}

impl Drop for Named<'_> {
    fn drop(&mut self) {
        let mut list = self.list.lock().unwrap();
        list.retain(|(_, program)| program.group != self.group);
    }
}

/// Every process in the sandbox except init and this one.
fn everything() -> HashSet<i32> {
    let own = std::process::id() as i32;
    let Ok(entries) = fs::read_dir("/proc") else {
        return HashSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|&pid| pid > 1 && pid != own && !is_zombie(pid))
        .collect()
}

fn remaining(kept: &HashSet<i32>) -> Vec<Pid> {
    everything()
        .difference(kept)
        .filter_map(|&pid| Pid::from_raw(pid))
        .collect()
}

fn gone_within(limit: Duration, kept: &HashSet<i32>) -> bool {
    let deadline = Instant::now() + limit;
    while !remaining(kept).is_empty() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
    true
}

fn is_zombie(pid: i32) -> bool {
    // The state comes after the name, which is in parentheses and can contain
    // some itself.
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| Some(stat.rsplit_once(')')?.1.trim_start().starts_with('Z')))
        .unwrap_or(true)
}
