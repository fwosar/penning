//! Penning keeps its own copies of artwork, so it doesn't matter if the
//! originals are moved.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::config::{Art, Config};
use crate::paths::Paths;
use crate::{Context, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Picture {
    /// Portrait, used on tiles.
    Cover,
    /// Landscape, used at the top of a page.
    Banner,
    /// The name as an image, drawn over the banner.
    Logo,
}

pub const FORMATS: &[&str] = &["jpg", "jpeg", "png", "webp"];

impl Art {
    pub fn get(&self, picture: Picture) -> Option<&str> {
        match picture {
            Picture::Cover => self.cover.as_deref(),
            Picture::Banner => self.banner.as_deref(),
            Picture::Logo => self.logo.as_deref(),
        }
    }

    fn get_mut(&mut self, picture: Picture) -> &mut Option<String> {
        match picture {
            Picture::Cover => &mut self.cover,
            Picture::Banner => &mut self.banner,
            Picture::Logo => &mut self.logo,
        }
    }
}

fn folder(paths: &Paths, chamber: &str) -> Result<PathBuf> {
    Ok(paths.chamber(chamber)?.join("art"))
}

pub fn file(paths: &Paths, chamber: &str, name: &str) -> Result<PathBuf> {
    // Penning writes the settings itself, but still don't follow a path that
    // leads somewhere else.
    let name = Path::new(name)
        .file_name()
        .ok_or_else(|| Error::Refused(format!("“{name}” is not a file name")))?;
    Ok(folder(paths, chamber)?.join(name))
}

pub fn set(
    paths: &Paths,
    chamber: &str,
    program: &str,
    picture: Picture,
    source: Option<&Path>,
) -> Result<()> {
    let mut config = Config::load(paths, chamber)?;
    let art = &mut config.program_mut(program)?.art;
    let new = source
        .map(|source| copy(&folder(paths, chamber)?, source))
        .transpose()?;
    let old = std::mem::replace(art.get_mut(picture), new);
    config.save(paths, chamber)?;
    if let Some(old) = old {
        let _ = fs::remove_file(file(paths, chamber, &old)?);
    }
    Ok(())
}

/// Every copy gets a new file name, so a changed picture can't be confused with
/// the old one.
fn copy(folder: &Path, source: &Path) -> Result<String> {
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_lowercase)
        .filter(|extension| FORMATS.contains(&extension.as_str()))
        .ok_or_else(|| {
            let source = source.display();
            let formats = FORMATS.join(", ");
            Error::Refused(format!(
                "{source} is not a picture of these kinds: {formats}"
            ))
        })?;
    let write = || {
        fs::create_dir_all(folder)?;
        let mut copy = tempfile::Builder::new()
            .prefix("")
            .suffix(&format!(".{extension}"))
            .tempfile_in(folder)?;
        io::copy(&mut File::open(source)?, &mut copy)?;
        let (_, path) = copy.keep()?;
        Ok(path)
    };
    let path = write().context(|| format!("copying {}", source.display()))?;
    let name = path.file_name().and_then(|name| name.to_str());
    Ok(name.expect("the name was made here").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Shortcut;

    #[test]
    fn pictures_are_copied_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("data"));
        let mut config = Config::default();
        config.add(Shortcut::new("Game", r"C:\game.exe")).unwrap();
        config.create(&paths, "games").unwrap();
        let source = dir.path().join("Picture.PNG");
        fs::write(&source, "one").unwrap();
        let set = |source| set(&paths, "games", "game", Picture::Cover, source);
        let current = || {
            let config = Config::load(&paths, "games").unwrap();
            let name = config.programs[0].art.cover.clone()?;
            Some(file(&paths, "games", &name).unwrap())
        };

        set(Some(&source)).unwrap();
        let first = current().unwrap();
        fs::write(&source, "two").unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"one");
        set(Some(&source)).unwrap();
        assert_eq!(fs::read(current().unwrap()).unwrap(), b"two");
        assert!(!first.exists());
        assert!(set(Some(Path::new("/etc/hosts"))).is_err());
        assert!(current().is_some());
        set(None).unwrap();
        assert!(current().is_none());
        assert_eq!(fs::read_dir(first.parent().unwrap()).unwrap().count(), 0);
        assert!(!file(&paths, "games", "../../x").unwrap().ends_with("../x"));
    }
}
