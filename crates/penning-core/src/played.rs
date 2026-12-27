//! The supervisor watches the processes in its chamber. That way a game counts
//! even if a launcher started it or Penning is closed. The supervisor can only
//! write to one file, which Penning opened for it. The next time the chamber
//! starts, that file is added to the totals, which no chamber can reach.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::config::Shortcut;
use crate::launch::windows_path;
use crate::paths::Paths;
use crate::{Context, Result};

const TOTALS_FILE: &str = "played.json";
const CURRENT_FILE: &str = "playing.json";
/// Programs in the chamber might get at the file, so it could contain anything.
const MAX_RECORD_BYTES: u64 = 4 * 1024 * 1024;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
/// How much play time can be lost if the chamber is killed.
const SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// The program of a new process may still be loading.
const MAX_LOOKUPS: u8 = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Played {
    pub seconds: u64,
    /// Unix time in seconds.
    pub last: i64,
}

/// Play time by lowercase Windows path. Paths ending in a backslash are
/// folders, and count whenever a program inside them runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Record(BTreeMap<String, Played>);

impl Record {
    fn parse(file: &Path) -> io::Result<Self> {
        let mut text = String::new();
        match File::open(file) {
            Ok(file) => file.take(MAX_RECORD_BYTES).read_to_string(&mut text)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        if text.is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_str(&text)?)
    }

    fn add(&mut self, other: Self) {
        let now = now();
        for (key, played) in other.0 {
            let total = self.0.entry(key).or_default();
            total.seconds = total.seconds.saturating_add(played.seconds);
            total.last = total.last.max(played.last.min(now));
        }
    }

    /// This includes anything else that runs from the program's folder, because
    /// many games start through a small launcher next to them. If another
    /// program in `all` is in the same folder, it doesn't.
    pub fn of(&self, program: &Shortcut, all: &[Shortcut]) -> Option<Played> {
        let path = key(&program.path);
        let folder = folders(&path).next_back().filter(|folder| {
            all.iter()
                .map(|other| key(&other.path))
                .all(|other| other == path || !other.starts_with(folder))
        });
        self.0.get(&folder.unwrap_or(path)).copied()
    }
}

pub fn read(paths: &Paths, chamber: &str) -> Result<Record> {
    let dir = paths.chamber(chamber)?;
    let file = dir.join(TOTALS_FILE);
    let mut record = Record::parse(&file).context(|| format!("reading {}", file.display()))?;
    // Whatever a chamber did to this file, it must not hide the totals.
    record.add(Record::parse(&dir.join(CURRENT_FILE)).unwrap_or_default());
    Ok(record)
}

/// The chamber must not be running.
pub(crate) fn begin(paths: &Paths, chamber: &str) -> Result<File> {
    let dir = paths.chamber(chamber)?;
    let record = read(paths, chamber)?;
    let current = dir.join(CURRENT_FILE);
    let write = || {
        let mut totals = NamedTempFile::new_in(&dir)?;
        serde_json::to_writer(&mut totals, &record)?;
        totals.flush()?;
        totals.persist(dir.join(TOTALS_FILE))?;
        File::create(&current)
    };
    write().context(|| format!("writing {}", current.display()))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

fn key(path: &str) -> String {
    path.to_lowercase()
}

/// The folders that can stand in for a program, innermost last. Drives and
/// their top-level folders are left out, because they hold too many unrelated
/// things.
fn folders(path: &str) -> impl DoubleEndedIterator<Item = String> {
    path.match_indices('\\')
        .skip(2)
        .map(|(end, _)| path[..=end].to_string())
        .collect::<Vec<_>>()
        .into_iter()
}

pub(crate) struct Recorder {
    file: File,
    prefix: PathBuf,
    proton: PathBuf,
    times: BTreeMap<String, (Duration, i64)>,
    /// Processes by PID and start time.
    known: HashMap<(i32, u64), Process>,
    sampled: Instant,
    saved: Instant,
}

enum Process {
    Unknown {
        tries: u8,
    },
    /// A program with this key.
    Program(String),
    /// Part of Wine, or not a Windows program.
    Other,
}

impl Recorder {
    pub fn new(file: File, prefix: PathBuf, proton: PathBuf) -> Self {
        let now = Instant::now();
        Self {
            file,
            prefix,
            proton,
            times: BTreeMap::new(),
            known: HashMap::new(),
            sampled: now,
            saved: now,
        }
    }

    /// Has to be called more often than every [`SAMPLE_INTERVAL`].
    pub fn tick(&mut self) {
        if self.sampled.elapsed() >= SAMPLE_INTERVAL {
            self.sample();
            if self.saved.elapsed() >= SAVE_INTERVAL {
                self.save();
            }
        }
    }

    pub fn finish(mut self) {
        self.sample();
        self.save();
    }

    fn sample(&mut self) {
        // This clock stops while the computer sleeps.
        let elapsed = self.sampled.elapsed();
        self.sampled = Instant::now();
        let mut known = std::mem::take(&mut self.known);
        self.known = processes()
            .map(|process| {
                let state = known.remove(&process);
                let state = match state {
                    None => self.look(process.0, 0),
                    Some(Process::Unknown { tries }) if tries < MAX_LOOKUPS => {
                        self.look(process.0, tries)
                    }
                    Some(state) => state,
                };
                (process, state)
            })
            .collect();
        let running: BTreeSet<String> = self
            .known
            .values()
            .filter_map(|process| match process {
                Process::Program(path) => Some(path),
                _ => None,
            })
            .flat_map(|path| folders(path).chain([path.clone()]))
            .collect();
        let now = now();
        let mut new = false;
        for key in running {
            let (time, last) = self.times.entry(key).or_insert_with(|| {
                new = true;
                (Duration::ZERO, now)
            });
            *time += elapsed;
            *last = now;
        }
        if new {
            self.save();
        }
    }

    fn save(&mut self) {
        self.saved = Instant::now();
        let record = Record(
            self.times
                .iter()
                .map(|(key, &(time, last))| {
                    let seconds = time.as_secs();
                    (key.clone(), Played { seconds, last })
                })
                .collect(),
        );
        let text = serde_json::to_vec(&record).expect("times are plain data");
        // The content only ever grows, so there's no need to truncate the file.
        if let Err(error) = self.file.write_all_at(&text, 0) {
            eprintln!("supervisor: play time could not be saved: {error}");
        }
    }

    /// This briefly stalls the process, so it isn't repeated every few seconds.
    fn look(&self, pid: i32, tries: u8) -> Process {
        let read = |name: &str| fs::read(format!("/proc/{pid}/{name}")).unwrap_or_default();
        let maps = read("maps");
        let maps = String::from_utf8_lossy(&maps);
        let programs: Vec<&str> = maps
            .lines()
            .filter_map(|line| Some(&line[line.find('/')?..]))
            .map(|path| path.strip_suffix(" (deleted)").unwrap_or(path))
            .filter(|path| path.to_lowercase().ends_with(".exe"))
            .collect();
        // Wine names the process after its program, cut to 15 bytes. Other
        // programs can be mapped too, for example to show their icons.
        let name = read("comm");
        let name = String::from_utf8_lossy(name.trim_ascii_end());
        let own = programs
            .iter()
            .find(|path| {
                let file = path.rsplit('/').next().unwrap_or_default();
                !name.is_empty() && file.starts_with(&*name)
            })
            .or(programs.first());
        let path = match own {
            Some(path) if Path::new(path).starts_with(&self.proton) => return Process::Other,
            Some(path) => windows_path(Path::new(path), &self.prefix).ok(),
            // Protected programs don't show their memory map.
            None => command_path(&read("cmdline")),
        };
        match path.map(|path| key(&path)) {
            Some(path) if path.starts_with(r"c:\windows\") => Process::Other,
            Some(path) => Process::Program(path),
            None => Process::Unknown { tries: tries + 1 },
        }
    }
}

fn command_path(command: &[u8]) -> Option<String> {
    let first = command.split(|&byte| byte == 0).next()?;
    let first = String::from_utf8_lossy(first).into_owned();
    let drive = first.get(1..3) == Some(r":\");
    (drive && first.to_lowercase().ends_with(".exe")).then_some(first)
}

fn processes() -> impl Iterator<Item = (i32, u64)> {
    let entries = fs::read_dir("/proc").into_iter().flatten().flatten();
    entries.filter_map(|entry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
        // The name is in parentheses and can contain some itself. The start
        // time is field 22.
        let (_, fields) = stat.rsplit_once(')')?;
        Some((pid, fields.split_whitespace().nth(19)?.parse().ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(times: &[(&str, u64)]) -> Record {
        let played = |&(key, seconds): &(&str, u64)| (key.into(), Played { seconds, last: 1 });
        Record(times.iter().map(played).collect())
    }

    #[test]
    fn folders_stand_for_programs_unless_too_broad() {
        let of = |path| folders(path).collect::<Vec<_>>();
        assert_eq!(
            of(r"c:\games\one\bin\a.exe"),
            [r"c:\games\one\", r"c:\games\one\bin\"]
        );
        assert!(of(r"c:\games\a.exe").is_empty());
        assert!(of("winecfg").is_empty());
    }

    #[test]
    fn a_game_is_told_apart_from_its_launcher() {
        let record = record(&[
            (r"c:\games\one\", 100),
            (r"c:\games\one\start.exe", 5),
            (r"c:\games\one\bin\", 95),
            (r"c:\games\one\bin\game.exe", 95),
        ]);
        let launcher = Shortcut::new("Launcher", r"C:\Games\One\Start.exe");
        let game = Shortcut::new("Game", r"C:\Games\One\bin\game.exe");
        let seconds = |program: &Shortcut, all: &[Shortcut]| {
            record.of(program, all).map_or(0, |played| played.seconds)
        };
        assert_eq!(seconds(&launcher, std::slice::from_ref(&launcher)), 100);
        let both = [launcher.clone(), game.clone()];
        assert_eq!(seconds(&launcher, &both), 5);
        assert_eq!(seconds(&game, &both), 95);
        assert_eq!(record.of(&Shortcut::new("x", "winecfg"), &both), None);
    }

    #[test]
    fn runs_add_up() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let chamber = paths.chamber("a").unwrap();
        fs::create_dir_all(&chamber).unwrap();
        for _ in 0..2 {
            let file = begin(&paths, "a").unwrap();
            let text = serde_json::to_vec(&record(&[("x", 10)])).unwrap();
            file.write_all_at(&text, 0).unwrap();
        }
        assert_eq!(read(&paths, "a").unwrap(), record(&[("x", 20)]));
        // The chamber could have written anything.
        fs::write(chamber.join(CURRENT_FILE), "nonsense").unwrap();
        assert_eq!(read(&paths, "a").unwrap(), record(&[("x", 10)]));
    }
}
