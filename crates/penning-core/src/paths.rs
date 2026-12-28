use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::LATEST;
use crate::{Context, Error, Result};

#[derive(Debug, Clone)]
pub struct Runtime {
    pub socket: PathBuf,
    pub lock: PathBuf,
    /// The chamber's filtered session bus.
    pub bus: PathBuf,
    /// The chamber's restricted Wayland socket.
    pub wayland: PathBuf,
    /// Output of bubblewrap and the supervisor from the last run.
    pub log: PathBuf,
    /// Output of the last Winetricks run started from the window.
    pub winetricks: PathBuf,
    pub unit: String,
}

#[derive(Debug, Clone)]
pub struct Paths {
    data: PathBuf,
    applications: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let base = match env::var_os("XDG_DATA_HOME").filter(|v| Path::new(v).is_absolute()) {
            Some(dir) => PathBuf::from(dir),
            None => home()?.join(".local/share"),
        };
        Ok(Self {
            data: base.join("penning"),
            applications: base.join("applications"),
        })
    }

    /// Puts everything in one folder, so the desktop isn't touched.
    pub fn at(data: impl Into<PathBuf>) -> Self {
        let data = data.into();
        let applications = data.join("applications");
        Self { data, applications }
    }

    pub fn applications(&self) -> &Path {
        &self.applications
    }

    /// Never shared with a chamber.
    pub fn data(&self) -> &Path {
        &self.data
    }

    pub fn chamber(&self, name: &str) -> Result<PathBuf> {
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(Error::ChamberName(name.to_string()));
        }
        Ok(self.data.join("chambers").join(name))
    }

    pub fn runtime(&self, chamber: &str) -> Result<Runtime> {
        self.chamber(chamber)?;
        let dir = runtime_dir()?.join("penning");
        fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
        Ok(Runtime {
            socket: dir.join(format!("{chamber}.sock")),
            lock: dir.join(format!("{chamber}.lock")),
            bus: dir.join(format!("{chamber}.bus")),
            wayland: dir.join(format!("{chamber}.wayland")),
            log: dir.join(format!("{chamber}.log")),
            winetricks: dir.join(format!("{chamber}.winetricks.log")),
            unit: format!("penning-{chamber}.scope"),
        })
    }

    /// Used by all chambers.
    pub fn voices(&self) -> PathBuf {
        self.data.join("voices")
    }

    /// Used by all chambers.
    pub fn umu(&self) -> PathBuf {
        self.data.join("umu")
    }

    pub fn proton_folder(&self) -> PathBuf {
        self.data.join("proton")
    }

    /// Newest last.
    pub fn proton_versions(&self) -> Result<Vec<String>> {
        let dir = self.proton_folder();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut versions = Vec::new();
        for entry in fs::read_dir(&dir).context(|| format!("reading {}", dir.display()))? {
            let entry = entry.context(|| format!("reading {}", dir.display()))?;
            if entry.path().join("proton").is_file() {
                versions.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        versions.sort_by_key(|v| version_key(v));
        Ok(versions)
    }

    /// The directory of `version`, or of the only one installed.
    pub fn proton(&self, version: &str) -> Result<PathBuf> {
        let dir = self.proton_folder();
        let installed = self.proton_versions()?;
        if version == LATEST {
            let newest = installed.last();
            return newest
                .map(|v| dir.join(v))
                .ok_or(Error::NoProton(dir.clone()));
        }
        if !installed.iter().any(|i| i == version) {
            return Err(Error::ProtonMissing(version.into()));
        }
        Ok(dir.join(version))
    }
}

pub fn home() -> Result<PathBuf> {
    absolute_variable("HOME")
}

/// Compares numbers as numbers, so 11-9 comes before 11-20.
pub(crate) fn version_key(name: &str) -> Vec<(u64, String)> {
    let mut key = Vec::new();
    let mut rest = name;
    while !rest.is_empty() {
        let text = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (word, after) = rest.split_at(text);
        let digits = after
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after.len());
        let (number, after) = after.split_at(digits);
        key.push((0, word.to_lowercase()));
        key.push((number.parse().unwrap_or(0), String::new()));
        rest = after;
    }
    key
}

pub fn runtime_dir() -> Result<PathBuf> {
    absolute_variable("XDG_RUNTIME_DIR")
}

/// The desktop's own Wayland socket, which chambers shouldn't get.
pub(crate) fn wayland_socket() -> Result<Option<PathBuf>> {
    let name = env::var_os("WAYLAND_DISPLAY").filter(|name| !name.is_empty());
    name.map(|name| Ok(runtime_dir()?.join(name))).transpose()
}

fn absolute_variable(name: &'static str) -> Result<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(Error::MissingVariable(name))
}

/// Resolves into the Nix store, because that path also exists inside the
/// sandbox.
pub fn tool(name: &'static str) -> Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .and_then(|candidate| {
            // The file may be a symlink to a multi-call binary that goes by its
            // own name, so only resolve the directory.
            let dir = fs::canonicalize(candidate.parent()?).ok()?;
            Some(dir.join(name))
        })
        .ok_or(Error::MissingTool(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_version_is_the_highest_one() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        assert!(matches!(paths.proton(LATEST), Err(Error::NoProton(_))));
        for version in ["GE-Proton11-9", "GE-Proton11-20", "GE-Proton10-34"] {
            let dir = dir.path().join("proton").join(version);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("proton"), "").unwrap();
        }
        assert!(paths.proton(LATEST).unwrap().ends_with("GE-Proton11-20"));
        assert!(paths.proton("GE-Proton11-9").is_ok());
        assert!(paths.proton("GE-Proton11-21").is_err());
    }

    #[test]
    fn chamber_names_cannot_leave_the_data_directory() {
        let paths = Paths::at("/data");
        assert_eq!(
            paths.chamber("blizzard").unwrap(),
            Path::new("/data/chambers/blizzard")
        );
        for name in ["", ".", "..", "a/b", "/etc", "with space"] {
            assert!(paths.chamber(name).is_err(), "{name:?} was accepted");
        }
    }
}
