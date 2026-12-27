//! Every step is an argument list, and nothing goes through a shell.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{Seek, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use command_fds::{CommandFdExt, FdMapping};

use crate::config::{Config, Global, LATEST, Shortcut};
use crate::options::Options;
use crate::paths::{Paths, home, tool};
use crate::protocol::{READY, Request, SESSION_PIPE, Settings};
use crate::sandbox::{Sandbox, Share, is_system, lendable};
use crate::{Context, Error, Result, seccomp};

const FILTER_FD: i32 = 3;

/// Sets up the upscalers, then replaces itself with the program.
const UPSCALERS: &str = include_str!("upscalers.py");

#[derive(Debug, Clone)]
pub enum Program {
    Saved(Shortcut),
    Windows(Vec<OsString>),
    Winetricks(Vec<String>),
    /// A Linux program from the host, for looking around in a chamber.
    Host(Vec<OsString>),
}

#[derive(Debug, Clone)]
pub struct Launch {
    pub chamber: String,
    pub config: Config,
    pub program: Program,
    /// Keep the program running when the process that started it exits. It gets
    /// no input or output.
    pub detached: bool,
}

impl Launch {
    pub(crate) fn options(&self) -> Options {
        match &self.program {
            Program::Saved(program) => program.options.or(&self.config.options),
            _ => self.config.options.clone(),
        }
    }

    pub(crate) fn request(&self, paths: &Paths) -> Result<Request> {
        let config = &self.config;
        let mut shares = config.shares.clone();
        shares.sort();
        shares.dedup();
        let settings = Settings {
            proton: paths.proton(&config.proton)?,
            network: config.network,
            display: config.display,
            gamescope: Some(config.gamescope.clone()).filter(|g| g.enabled),
            shares,
        };

        let own = self.options();
        // Variables set by hand win, so they can override an option.
        let global = Global::load(paths)?.variables;
        let mut variables = global.clone();
        variables.extend(own.variables());
        variables.extend(config.variables.clone());
        let mut session_variables = global;
        session_variables.extend(config.options.variables());
        session_variables.extend(config.variables.clone());
        let winetricks = matches!(self.program, Program::Winetricks(_));
        let mut session = None;
        let mut file = None;
        let mut lent = None;
        let command = match &self.program {
            Program::Windows(command) | Program::Host(command) => command.clone(),
            Program::Winetricks(verbs) => ["winetricks"]
                .into_iter()
                .chain(verbs.iter().map(String::as_str))
                .map(Into::into)
                .collect(),
            Program::Saved(program) => {
                variables.extend(program.variables.clone());
                let mut command = vec![OsString::from(&program.path)];
                command.extend(program.arguments.iter().map(Into::into));
                command
            }
        };
        let (name, arguments) = command
            .split_first()
            .ok_or_else(|| Error::Refused("no program was named".into()))?;
        let mut argv: Vec<OsString> = Vec::new();
        if let Program::Host(_) = self.program {
            argv.push(host_program(name)?.into());
        } else {
            let umu = tool("umu-run")?;
            if !winetricks {
                session = Some(wine_session(&umu));
            }
            argv.push(umu.into());
            let prefix = paths.chamber(&self.chamber)?.join("prefix");
            file = find_file(name, &prefix)?;
            if let Program::Windows(_) = self.program
                && let Some(path) = &file
                && !path.starts_with(&prefix)
                && !path.starts_with(&settings.proton)
                && !settings.shares.iter().any(|s| path.starts_with(&s.path))
                && let Ok(real) = fs::canonicalize(path)
                && real.is_file()
            {
                if !is_system(&real) {
                    lent = Some(lendable(&real, &home()?, paths.data())?);
                }
                file = Some(real);
            }
            match &file {
                Some(file) => argv.push(windows_path(file, &prefix)?.into()),
                None => argv.push(name.clone()),
            }
            for variables in [&mut variables, &mut session_variables] {
                // This waits until everything else in the prefix has exited,
                // which only Winetricks wants.
                let verb = if winetricks {
                    "waitforexitandrun"
                } else {
                    "run"
                };
                variables.insert("PROTON_VERB".into(), verb.into());
                if settings.wayland() {
                    variables.insert("PROTON_ENABLE_WAYLAND".into(), "1".into());
                }
            }
        }
        argv.extend(arguments.iter().cloned());
        if session.is_some() && wants_upscalers(&variables) {
            let python = tool("python3")?.into();
            argv.splice(0..0, [python, "-I".into(), "-c".into(), UPSCALERS.into()]);
        }
        let program = argv
            .into_iter()
            .map(|item| {
                item.into_string()
                    .map_err(|raw| Error::Encoding(raw.to_string_lossy().into_owned()))
            })
            .collect::<Result<_>>()?;
        let name = match &self.program {
            Program::Saved(program) => Some(program.name.clone()),
            _ => None,
        };
        Ok(Request {
            name,
            detached: self.detached,
            settings,
            any_proton: config.proton == LATEST,
            program,
            exclusive: winetricks,
            file,
            lent,
            session,
            session_variables,
            variables,
        })
    }

    pub(crate) fn sandbox(&self, paths: &Paths, settings: &Settings) -> Result<Sandbox> {
        let prefix = paths.chamber(&self.chamber)?.join("prefix");
        let umu = paths.umu();
        for dir in [&prefix, &umu] {
            fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
        }
        let mut sandbox = Sandbox::new(&prefix)?;
        let umu_target = sandbox.home().join(".local/share/umu");
        sandbox
            .bind(&prefix, &prefix, true)
            .bind(&settings.proton, &settings.proton, false)
            .bind(&umu, &umu_target, true)
            .network(settings.network)
            .x11(settings.x11())
            .variable("WINEPREFIX", &prefix)
            .variable("PROTONPATH", &settings.proton)
            // Proton would write its logs to the home directory, which isn't
            // kept.
            .variable("PROTON_LOG_DIR", &prefix)
            .variable("GAMEID", "umu-penning");
        let mangohud = sandbox.home().join(".config/MangoHud");
        if mangohud.is_dir() {
            sandbox.bind(&mangohud, &mangohud, false);
        }
        let voices = paths.voices();
        if voices.is_dir() {
            sandbox
                .bind(&voices, &voices, false)
                .variable("PROTON_VOICE_FILES", &voices);
        }
        for share in &settings.shares {
            sandbox.share(share, paths.data())?;
        }
        Ok(sandbox)
    }
}

/// Also true if the upscalers are only enabled by variables set by hand.
fn wants_upscalers(variables: &BTreeMap<String, String>) -> bool {
    [
        "PROTON_FSR3_UPGRADE",
        "PROTON_FSR4_UPGRADE",
        "PROTON_DLSS_UPGRADE",
        "PROTON_XESS_UPGRADE",
        "PROTON_USE_OPTISCALER",
    ]
    .iter()
    .filter_map(|&name| variables.get(name))
    .any(|value| !matches!(value.as_str(), "" | "0"))
}

/// Returns `None` if `name` isn't a path and Wine has to look it up.
pub fn find_file(name: &OsStr, prefix: &Path) -> Result<Option<PathBuf>> {
    let path = Path::new(name);
    if path.is_absolute() {
        return Ok(Some(path.to_path_buf()));
    }
    let Some((drive, rest)) = name.to_str().and_then(|n| n.split_once(':')) else {
        return Ok(None);
    };
    let mut file = match drive {
        "c" | "C" => prefix.join("drive_c"),
        "z" | "Z" => PathBuf::from("/"),
        _ => return Ok(None),
    };
    for part in rest.split(['\\', '/']).filter(|part| !part.is_empty()) {
        file = entry(&file, part).ok_or_else(|| {
            Error::Refused(format!("there is no {} in the chamber", name.display()))
        })?;
    }
    Ok(Some(file))
}

/// The file has to exist.
pub fn program_path(name: &OsStr, prefix: &Path) -> Result<String> {
    match find_file(name, prefix)? {
        Some(file) if file.is_file() => windows_path(&file, prefix),
        Some(file) => Err(Error::Refused(format!("{} is not a file", file.display()))),
        None => Err(Error::Refused(
            r"give the program's full path, such as C:\Games\game.exe".into(),
        )),
    }
}

/// Ignores case like Windows does.
fn entry(dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = dir.join(name);
    if exact.exists() {
        return Some(exact);
    }
    let name = name.to_lowercase();
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().to_lowercase() == name)
        .map(|e| e.path())
}

/// Given a Unix path, Proton starts the program through its `umu.exe`, which
/// waits until no other program is running in the prefix. That never happens
/// while our session is open.
pub fn windows_path(path: &Path, prefix: &Path) -> Result<String> {
    let (drive, rest) = match path.strip_prefix(prefix.join("drive_c")) {
        Ok(rest) => ("C:", rest),
        Err(_) => ("Z:", path.strip_prefix("/").unwrap_or(path)),
    };
    let rest = rest
        .to_str()
        .ok_or_else(|| Error::Encoding(path.to_string_lossy().into_owned()))?;
    Ok(format!(r"{drive}\{}", rest.replace('/', r"\")))
}

/// Without this, the wineserver and the desktop would belong to whichever
/// program came first, and exit with it.
fn wine_session(umu: &Path) -> Vec<String> {
    let pipe = format!(r"\\?\unix{}", SESSION_PIPE.replace('/', r"\"));
    let script =
        format!("rundll32 user32.dll,GetDesktopWindow & echo {READY} & set /p PENNING=<{pipe}");
    vec![
        umu.to_string_lossy().into_owned(),
        "cmd".into(),
        "/c".into(),
        script,
    ]
}

fn host_program(name: &OsString) -> Result<PathBuf> {
    if Path::new(name).components().count() > 1 {
        return Ok(name.into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .and_then(|found| Some(fs::canonicalize(found.parent()?).ok()?.join(name)))
        .ok_or_else(|| Error::Refused(format!("{} was not found", name.to_string_lossy())))
}

/// Wraps `program` in `sandbox` and in a systemd scope called `unit`. The
/// sandbox inherits `descriptors` under the given numbers. bubblewrap itself
/// keeps `held` open until everything inside has exited.
pub fn confine(
    sandbox: &Sandbox,
    unit: &str,
    held: Option<i32>,
    descriptors: impl IntoIterator<Item = (OwnedFd, i32)>,
    program: &[OsString],
) -> Result<Command> {
    let mut command = Command::new(tool("systemd-run")?);
    command
        .args(["--user", "--scope", "--quiet", "--collect"])
        .arg("--property=TimeoutStopSec=10")
        .arg(format!("--unit={unit}"))
        .arg("--")
        .arg(tool("bwrap")?)
        .args(["--seccomp", &FILTER_FD.to_string()]);
    if let Some(descriptor) = held {
        command.args(["--sync-fd", &descriptor.to_string()]);
    }
    command.args(sandbox.arguments()).args(program);

    let mut mappings = vec![FdMapping {
        parent_fd: filter()?,
        child_fd: FILTER_FD,
    }];
    mappings.extend(
        descriptors
            .into_iter()
            .map(|(parent_fd, child_fd)| FdMapping {
                parent_fd,
                child_fd,
            }),
    );
    command
        .fd_mappings(mappings)
        .expect("descriptor numbers are distinct");
    Ok(command)
}

fn filter() -> Result<OwnedFd> {
    let mut file = tempfile::tempfile().context(|| "creating the system-call filter".into())?;
    file.write_all(&seccomp::bytes())
        .and_then(|()| file.rewind())
        .context(|| "writing the system-call filter".into())?;
    Ok(file.into())
}

/// `PATH` or `PATH:rw`.
pub fn parse_share(value: &str) -> Share {
    let (path, writable) = match value.strip_suffix(":rw") {
        Some(path) => (path, true),
        None => (value, false),
    };
    Share {
        path: PathBuf::from(path),
        writable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_are_found_whatever_their_case() {
        let prefix = tempfile::tempdir().unwrap();
        let game = prefix.path().join("drive_c/Program Files/Game/Game.exe");
        fs::create_dir_all(game.parent().unwrap()).unwrap();
        fs::write(&game, "").unwrap();
        let find = |name: &str| find_file(name.as_ref(), prefix.path());
        for name in [
            r"C:\Program Files\Game\Game.exe",
            r"c:\program files/GAME\game.EXE",
        ] {
            assert_eq!(find(name).unwrap().unwrap(), game);
        }
        assert!(find(r"C:\Program Files\Other.exe").is_err());
        assert_eq!(find("notepad").unwrap(), None);
    }

    #[test]
    fn global_variables_come_last() {
        let data = tempfile::tempdir().unwrap();
        let paths = Paths::at(data.path());
        fs::create_dir_all(paths.proton_folder().join("GE-1")).unwrap();
        fs::write(paths.proton_folder().join("GE-1/proton"), "").unwrap();
        let map = |pairs: &[(&str, &str)]| {
            let pairs = pairs
                .iter()
                .map(|&(name, value)| (name.into(), value.into()));
            pairs.collect::<BTreeMap<String, String>>()
        };
        let global = Global {
            variables: map(&[("A", "global"), ("B", "global"), ("PROTON_LOG", "1")]),
        };
        global.save(&paths).unwrap();
        assert_eq!(Global::load(&paths).unwrap(), global);
        let mut config = Config {
            variables: map(&[("B", "chamber")]),
            ..Config::default()
        };
        config.options.log = Some(false);
        let launch = Launch {
            chamber: "games".into(),
            config,
            program: Program::Host(vec!["/bin/sh".into()]),
            detached: false,
        };
        let request = launch.request(&paths).unwrap();
        let expected = map(&[("A", "global"), ("B", "chamber"), ("PROTON_LOG", "0")]);
        assert_eq!(request.variables, expected);
        assert_eq!(request.session_variables, expected);
    }

    #[test]
    fn programs_get_windows_paths() {
        let name = |path: &str| windows_path(Path::new(path), Path::new("/data/prefix")).unwrap();
        assert_eq!(
            name("/data/prefix/drive_c/Program Files (x86)/a.exe"),
            r"C:\Program Files (x86)\a.exe"
        );
        assert_eq!(name("/data/prefix/setup.exe"), r"Z:\data\prefix\setup.exe");
        assert_eq!(name("/games/a.exe"), r"Z:\games\a.exe");
    }
}
