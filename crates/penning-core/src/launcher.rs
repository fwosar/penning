use std::ffi::OsStr;
use std::fs;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};

use image::ImageFormat;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::config::{Config, Shortcut};
use crate::paths::Paths;
use crate::{Context, Result, icon};

/// Penning's own desktop ID, and the prefix of all its entries.
pub(crate) const DESKTOP_ID: &str = "io.github.fwosar.Penning";

pub(crate) fn update(paths: &Paths, chamber: &str, config: &Config) -> Result<()> {
    let icons = paths.chamber(chamber)?.join("icons");
    let mut wanted = Vec::new();
    for program in config.programs.iter().filter(|program| program.launcher) {
        let name = file_name(chamber, &program.name);
        let picture = icons.join(&name).with_added_extension("png");
        let picture = match png(paths, chamber, program) {
            Some(png) => {
                write(&picture, &png)?;
                Some(picture)
            }
            None => None,
        };
        let entry = paths
            .applications()
            .join(&name)
            .with_added_extension("desktop");
        let text = text(chamber, &program.name, picture.as_deref());
        write(&entry, text.as_bytes())?;
        wanted.extend(picture);
        wanted.push(entry);
    }
    for file in entries(paths, chamber)?.into_iter().chain(files(&icons)?) {
        if !wanted.contains(&file) {
            fs::remove_file(&file).context(|| format!("deleting {}", file.display()))?;
        }
    }
    Ok(())
}

pub(crate) fn remove(paths: &Paths, chamber: &str) -> Result<()> {
    for file in entries(paths, chamber)? {
        fs::remove_file(&file).context(|| format!("deleting {}", file.display()))?;
    }
    Ok(())
}

fn entries(paths: &Paths, chamber: &str) -> Result<Vec<PathBuf>> {
    // Chamber folders never have a dot in their name, so this can't match
    // another chamber's entries.
    let start = format!("{DESKTOP_ID}.{chamber}.");
    let mut entries = files(paths.applications())?;
    entries.retain(|file| {
        let name = file.file_name().and_then(OsStr::to_str);
        name.is_some_and(|name| name.starts_with(&start) && name.ends_with(".desktop"))
    });
    Ok(entries)
}

fn files(folder: &Path) -> Result<Vec<PathBuf>> {
    match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        entries => Ok(entries
            .context(|| format!("reading {}", folder.display()))?
            .flatten()
            .map(|entry| entry.path())
            .collect()),
    }
}

/// Program names can contain anything. File names can't.
fn file_name(chamber: &str, program: &str) -> String {
    let hash = Sha256::digest(program.as_bytes());
    let hash: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{DESKTOP_ID}.{chamber}.{hash}")
}

fn png(paths: &Paths, chamber: &str, program: &Shortcut) -> Option<Vec<u8>> {
    let icon = icon::of(paths, chamber, &program.path)?;
    let icon = image::load_from_memory_with_format(&icon, ImageFormat::Ico).ok()?;
    let mut png = Cursor::new(Vec::new());
    icon.write_to(&mut png, ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

fn text(chamber: &str, program: &str, icon: Option<&Path>) -> String {
    let icon = icon.and_then(Path::to_str).unwrap_or(DESKTOP_ID);
    // Look up Penning in PATH, because its location changes with every update.
    // If it's uninstalled, TryExec hides the entry.
    let command = format!("penning run --detach {chamber} {}", quote(program));
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTryExec=penning\nIcon={}\n",
        escape(program),
        escape(&command),
        escape(icon)
    )
}

fn quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '`' | '$' | '\\' => quoted.extend(['\\', c]),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn escape(text: &str) -> String {
    text.replace('\\', r"\\")
        .replace('\n', r"\n")
        .replace('\r', r"\r")
        .replace('\t', r"\t")
}

/// Desktops watch these files, so only replace one if its content changed.
fn write(file: &Path, content: &[u8]) -> Result<()> {
    if fs::read(file).is_ok_and(|old| old == content) {
        return Ok(());
    }
    let write = || {
        let folder = file.parent().expect("it is in a folder");
        fs::create_dir_all(folder)?;
        let mut new = NamedTempFile::new_in(folder)?;
        new.write_all(content)?;
        new.persist(file)?;
        Ok(())
    };
    write().context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(paths: &Paths) -> Vec<String> {
        let mut names: Vec<_> = files(paths.applications())
            .unwrap()
            .iter()
            .map(|file| {
                let text = fs::read_to_string(file).unwrap();
                let exec = text.lines().find(|line| line.starts_with("Exec="));
                exec.unwrap().replace("Exec=penning run --detach ", "")
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn entries_follow_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let mut config = Config::default();
        config.add(Shortcut::new("Game", "game")).unwrap();
        config.add(Shortcut::new("Other", "other")).unwrap();
        config.save(&paths, "games").unwrap();
        assert!(names(&paths).is_empty());

        config.program_mut("Game").unwrap().launcher = true;
        config.save(&paths, "games").unwrap();
        config.save(&paths, "games-2").unwrap();
        assert_eq!(names(&paths), [r#"games "Game""#, r#"games-2 "Game""#]);

        config.rename("Game", "New").unwrap();
        config.save(&paths, "games").unwrap();
        assert_eq!(names(&paths), [r#"games "New""#, r#"games-2 "Game""#]);

        config.remove("New").unwrap();
        config.save(&paths, "games").unwrap();
        assert_eq!(names(&paths), [r#"games-2 "Game""#]);

        remove(&paths, "games-2").unwrap();
        assert!(names(&paths).is_empty());
    }

    #[test]
    fn other_entries_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        fs::create_dir_all(paths.applications()).unwrap();
        for name in [
            "firefox.desktop",
            "io.github.fwosar.Penning.desktop",
            "io.github.fwosar.Penning.games-2.0.desktop",
        ] {
            fs::write(paths.applications().join(name), "").unwrap();
        }
        Config::default().save(&paths, "games").unwrap();
        remove(&paths, "games").unwrap();
        assert_eq!(files(paths.applications()).unwrap().len(), 3);
    }

    #[test]
    fn any_name_is_one_argument_on_one_line() {
        let text = text("games", "50% \"off\" $HOME\n\\", None);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[2], r#"Name=50% "off" $HOME\n\\"#);
        assert_eq!(
            lines[3],
            r#"Exec=penning run --detach games "50%% \\"off\\" \\$HOME\n\\\\""#
        );
        assert_eq!(lines.len(), 6);
    }
}
