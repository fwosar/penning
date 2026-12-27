//! The settings file sits next to the prefix, not inside it, so programs in the
//! chamber can't read it or give themselves more access.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::gamescope::Gamescope;
use crate::options::Options;
use crate::paths::Paths;
use crate::sandbox::Share;
use crate::{Context, Error, Result, launcher};

const FILE: &str = "chamber.toml";
const GLOBAL: &str = "settings.toml";
/// Socket paths have to be short.
const MAX_FOLDER_NAME: usize = 40;

/// Stands for the newest installed Proton version.
pub const LATEST: &str = "latest";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Display name, if it differs from the folder name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// An installed version, or [`LATEST`].
    pub proton: String,
    pub network: bool,
    pub display: Display,
    pub gamescope: Gamescope,
    /// Defaults for all programs in the chamber.
    pub options: Options,
    pub variables: BTreeMap<String, String>,
    pub shares: Vec<Share>,
    pub programs: Vec<Shortcut>,
}

/// Wine puts all programs of a prefix on the same display, so this can't be set
/// per program. Gamescope replaces it with its own X server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Display {
    #[default]
    Wayland,
    /// The session's X server. Lets the chamber watch other windows.
    X11,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shortcut {
    pub name: String,
    /// A Windows path, a Unix path, or a program name for Wine to look up.
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub options: Options,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, String>,
    /// Only ever set by the user.
    #[serde(default, alias = "library", skip_serializing_if = "is_off")]
    pub favourite: bool,
    #[serde(default, skip_serializing_if = "is_off")]
    pub launcher: bool,
    #[serde(default, skip_serializing_if = "Art::is_empty")]
    pub art: Art,
}

/// File names in the chamber's `art` folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Art {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

impl Art {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn is_off(value: &bool) -> bool {
    !value
}

fn is_default(options: &Options) -> bool {
    *options == Options::default()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: None,
            proton: LATEST.into(),
            network: true,
            display: Display::default(),
            gamescope: Gamescope::default(),
            options: Options::default(),
            variables: BTreeMap::new(),
            shares: Vec::new(),
            programs: Vec::new(),
        }
    }
}

impl Shortcut {
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            arguments: Vec::new(),
            options: Options::default(),
            variables: BTreeMap::new(),
            favourite: false,
            launcher: false,
            art: Art::default(),
        }
    }
}

impl Config {
    pub fn load(paths: &Paths, chamber: &str) -> Result<Self> {
        let file = paths.chamber(chamber)?.join(FILE);
        let text = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NoChamber(chamber.into()));
            }
            text => text.context(|| format!("reading {}", file.display()))?,
        };
        toml::from_str(&text).map_err(|e| Error::Config {
            file,
            reason: e.to_string(),
        })
    }

    /// The display name can be anything. If there's already a prefix, it's used
    /// as it is.
    pub fn create(&self, paths: &Paths, name: &str) -> Result<String> {
        let taken = Taken::read(paths, None)?;
        let name = taken.check(name)?;
        let chamber = taken.folder(name);
        let config = Self {
            name: (chamber != name).then(|| name.to_string()),
            ..self.clone()
        };
        config.save(paths, &chamber)?;
        Ok(chamber)
    }

    pub fn title<'a>(&'a self, chamber: &'a str) -> &'a str {
        self.name.as_deref().unwrap_or(chamber)
    }

    pub fn save(&self, paths: &Paths, chamber: &str) -> Result<()> {
        let dir = paths.chamber(chamber)?;
        let file = dir.join(FILE);
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config {
            file: file.clone(),
            reason: e.to_string(),
        })?;
        write(&file, &text)?;
        launcher::update(paths, chamber, self)
    }

    /// If `name` is `None`, returns the only program there is.
    pub fn program(&self, name: Option<&str>) -> Result<&Shortcut> {
        let found = match name {
            Some(name) => self.position(name).map(|i| &self.programs[i]),
            None if self.programs.len() == 1 => self.programs.first(),
            None => None,
        };
        found.ok_or_else(|| {
            let names: Vec<_> = self.programs.iter().map(|p| p.name.as_str()).collect();
            Error::Refused(match (name, names.is_empty()) {
                (_, true) => "the chamber has no saved programs".into(),
                (Some(name), _) => format!("there is no “{name}”, only: {}", names.join(", ")),
                (None, _) => format!("choose a program: {}", names.join(", ")),
            })
        })
    }

    pub fn add(&mut self, program: Shortcut) -> Result<()> {
        self.check_name(&program.name, None)?;
        self.programs.push(program);
        Ok(())
    }

    pub fn rename(&mut self, program: &str, name: &str) -> Result<()> {
        let index = self.position(self.program(Some(program))?.name.as_str());
        self.check_name(name, index)?;
        self.programs[index.expect("it was just found")].name = name.into();
        Ok(())
    }

    fn check_name(&self, name: &str, index: Option<usize>) -> Result<()> {
        if name.trim().is_empty() {
            return Err(Error::Refused("a program needs a name".into()));
        }
        if self.position(name).is_some_and(|i| Some(i) != index) {
            return Err(Error::Refused(format!("there already is a “{name}”")));
        }
        Ok(())
    }

    pub fn program_mut(&mut self, name: &str) -> Result<&mut Shortcut> {
        let name = self.program(Some(name))?.name.clone();
        let index = self.position(&name).expect("it was just found");
        Ok(&mut self.programs[index])
    }

    pub fn remove(&mut self, name: &str) -> Result<Shortcut> {
        let name = self.program(Some(name))?.name.clone();
        let index = self.position(&name).expect("it was just found");
        Ok(self.programs.remove(index))
    }

    fn position(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.programs
            .iter()
            .position(|p| p.name.to_lowercase() == name)
    }

    pub fn share(&mut self, share: Share) {
        self.unshare(&share.path);
        self.shares.push(share);
        self.shares.sort();
    }

    pub fn unshare(&mut self, path: &Path) -> bool {
        let before = self.shares.len();
        self.shares.retain(|s| s.path != path);
        self.shares.len() != before
    }
}

/// Atomic, so a crash can't leave half a file behind.
fn write(file: &Path, text: &str) -> Result<()> {
    let write = || {
        let dir = file.parent().expect("settings are in a folder");
        fs::create_dir_all(dir)?;
        let mut new = NamedTempFile::new_in(dir)?;
        new.write_all(text.as_bytes())?;
        new.as_file().sync_all()?;
        new.persist(file)?;
        Ok(())
    };
    write().context(|| format!("writing {}", file.display()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Global {
    /// Chambers and programs can override these.
    pub variables: BTreeMap<String, String>,
}

impl Global {
    pub fn load(paths: &Paths) -> Result<Self> {
        let file = paths.data().join(GLOBAL);
        let text = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            text => text.context(|| format!("reading {}", file.display()))?,
        };
        toml::from_str(&text).map_err(|e| Error::Config {
            file,
            reason: e.to_string(),
        })
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let file = paths.data().join(GLOBAL);
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config {
            file: file.clone(),
            reason: e.to_string(),
        })?;
        write(&file, &text)
    }
}

/// Both display names and folder names count, so either one always refers to a
/// single chamber.
struct Taken(Vec<String>);

impl Taken {
    fn read(paths: &Paths, except: Option<&str>) -> Result<Self> {
        let mut taken = Vec::new();
        for chamber in chambers(paths)? {
            if Some(chamber.as_str()) != except {
                taken.push(title(paths, &chamber).to_lowercase());
                taken.push(chamber.to_lowercase());
            }
        }
        Ok(Self(taken))
    }

    fn has(&self, name: &str) -> bool {
        self.0.contains(&name.to_lowercase())
    }

    fn check<'a>(&self, name: &'a str) -> Result<&'a str> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::Refused("a chamber needs a name".into()));
        }
        if name.chars().any(char::is_control) {
            return Err(Error::Refused("a name has to be one line".into()));
        }
        if self.has(name) {
            return Err(Error::Refused(format!("there already is a “{name}”")));
        }
        Ok(name)
    }

    /// The name also ends up in paths, sockets and a systemd unit, so keep it
    /// simple.
    fn folder(&self, name: &str) -> String {
        let simple = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        // A leading "-" would look like a command-line option.
        if name.len() <= MAX_FOLDER_NAME && name.chars().all(simple) && !name.starts_with('-') {
            return name.into();
        }
        let words: Vec<_> = name
            .split(|c| !simple(c))
            .filter(|word| !word.is_empty())
            .collect();
        let mut folder = words.join("-");
        folder.truncate(MAX_FOLDER_NAME);
        let folder = match folder.trim_matches('-') {
            "" => "chamber",
            folder => folder,
        };
        let numbered = (2..).map(|n| format!("{folder}-{n}"));
        std::iter::once(folder.to_string())
            .chain(numbered)
            .find(|folder| !self.has(folder))
            .expect("there is always another number")
    }
}

/// The folder keeps its name, so this works while the chamber is running.
pub fn rename(paths: &Paths, chamber: &str, name: &str) -> Result<()> {
    let mut config = Config::load(paths, chamber)?;
    let name = Taken::read(paths, Some(chamber))?.check(name)?;
    config.name = (name != chamber).then(|| name.to_string());
    config.save(paths, chamber)
}

/// Works even if the settings can't be read.
pub fn title(paths: &Paths, chamber: &str) -> String {
    match Config::load(paths, chamber) {
        Ok(config) => config.title(chamber).into(),
        Err(_) => chamber.into(),
    }
}

pub fn find(paths: &Paths, name: &str) -> Result<String> {
    let chambers = chambers(paths)?;
    if chambers.iter().any(|chamber| chamber == name) {
        return Ok(name.into());
    }
    let wanted = name.to_lowercase();
    chambers
        .into_iter()
        .find(|chamber| {
            chamber.to_lowercase() == wanted || title(paths, chamber).to_lowercase() == wanted
        })
        .ok_or_else(|| Error::NoChamber(name.into()))
}

pub fn chambers(paths: &Paths) -> Result<Vec<String>> {
    let dir: PathBuf = paths.data().join("chambers");
    let entries = match fs::read_dir(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.context(|| format!("reading {}", dir.display()))?,
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.path().join(FILE).is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(name: &str) -> Shortcut {
        Shortcut {
            name: name.into(),
            path: r"C:\Program Files (x86)\a.exe".into(),
            arguments: vec!["--flag".into(), "two words".into()],
            options: Options {
                hdr: Some(false),
                ..Options::default()
            },
            variables: BTreeMap::from([("A".into(), "b".into())]),
            favourite: true,
            launcher: true,
            art: Art::default(),
        }
    }

    #[test]
    fn chambers_can_have_any_name() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let create = |name: &str| Config::default().create(&paths, name);
        assert_eq!(create("games").unwrap(), "games");
        assert_eq!(create("Battle.net").unwrap(), "Battle-net");
        assert_eq!(create(" Battle/net! ").unwrap(), "Battle-net-2");
        assert_eq!(create("--help").unwrap(), "help");
        assert_eq!(create("../..").unwrap(), "chamber");
        assert_eq!(create("ゲーム").unwrap(), "chamber-2");
        assert_eq!(create(&"long name ".repeat(20)).unwrap().len(), 39);
        for taken in ["Games", "battle.net", "battle-net-2", " ", "a\nb"] {
            assert!(create(taken).is_err(), "{taken:?} was accepted");
        }
        assert_eq!(title(&paths, "Battle-net-2"), "Battle/net!");
        assert_eq!(find(&paths, "BATTLE.NET").unwrap(), "Battle-net");
        assert_eq!(find(&paths, "Battle-net").unwrap(), "Battle-net");
        assert!(matches!(find(&paths, "x"), Err(Error::NoChamber(_))));
    }

    #[test]
    fn programs_in_the_former_library_are_favourites() {
        let program = |line: &str| {
            let text = format!("[[programs]]\nname = 'a'\npath = 'b'\n{line}");
            let config: Config = toml::from_str(&text).unwrap();
            config.programs[0].favourite
        };
        assert!(program("library = true"));
        assert!(!program("library = false"));
        assert!(program("favourite = true"));
        assert!(!program(""));
    }

    #[test]
    fn renaming_a_chamber_keeps_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        for name in ["battlenet", "other"] {
            Config::default().create(&paths, name).unwrap();
        }
        rename(&paths, "battlenet", "Battle.net").unwrap();
        assert_eq!(chambers(&paths).unwrap(), ["battlenet", "other"]);
        assert_eq!(title(&paths, "battlenet"), "Battle.net");
        assert!(rename(&paths, "other", "battle.NET").is_err());
        // Otherwise the name would be ambiguous.
        assert!(rename(&paths, "other", "battlenet").is_err());
        rename(&paths, "battlenet", "battlenet").unwrap();
        assert_eq!(Config::load(&paths, "battlenet").unwrap().name, None);
    }

    #[test]
    fn a_chamber_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        assert!(matches!(
            Config::load(&paths, "games"),
            Err(Error::NoChamber(_))
        ));
        let mut config = Config {
            display: Display::X11,
            gamescope: Gamescope {
                enabled: true,
                output: "2560x1440".parse().ok(),
                ..Gamescope::default()
            },
            options: Options {
                hdr: Some(true),
                ..Options::default()
            },
            network: false,
            ..Config::default()
        };
        config.share(Share {
            path: "/games".into(),
            writable: true,
        });
        config.add(shortcut("One")).unwrap();
        config.create(&paths, "games").unwrap();
        assert_eq!(Config::load(&paths, "games").unwrap(), config);
        assert!(config.create(&paths, "games").is_err());
        assert_eq!(chambers(&paths).unwrap(), ["games"]);
    }

    #[test]
    fn files_can_be_short_but_not_wrong() {
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
        let config: Config = toml::from_str("display = \"x11\"").unwrap();
        assert_eq!(config.display, Display::X11);
        // A typo in a restriction must not be silently ignored.
        assert!(toml::from_str::<Config>("netwrok = false").is_err());
    }

    #[test]
    fn programs_are_found_by_name() {
        let mut config = Config::default();
        assert!(config.program(None).is_err());
        config.add(shortcut("Battle.net")).unwrap();
        assert_eq!(config.program(None).unwrap().name, "Battle.net");
        assert_eq!(
            config.program(Some("battle.NET")).unwrap().name,
            "Battle.net"
        );
        assert!(config.add(shortcut("BATTLE.net")).is_err());
        config.add(shortcut("Zygor")).unwrap();
        assert!(config.program(None).is_err());
        assert!(config.rename("zygor", "battle.net").is_err());
        assert!(config.rename("zygor", " ").is_err());
        config.rename("zygor", "ZYGOR").unwrap();
        assert_eq!(config.programs[1].name, "ZYGOR");
        config.remove("zygor").unwrap();
        assert!(config.remove("zygor").is_err());
        assert_eq!(config.programs.len(), 1);
    }
}
