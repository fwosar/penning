//! All of Proton's voices use the same model, so there is nothing to choose.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::Sha256;
use tempfile::TempDir;

use crate::download::{Counted, TEMPORARY_PREFIX, agent, lock};
use crate::paths::Paths;
use crate::{Context, Error, Result};

/// Pinned to one revision, because the checksums belong to it.
const BASE_URL: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/6992629d6fdfcf57cbf19cae34e747a532a390f6/en/en_US/libritts_r/medium/";

struct Part {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

const FILES: [Part; 2] = [
    Part {
        name: "en_US-libritts_r-medium.onnx",
        size: 78_580_914,
        sha256: "10bb85e071d616fcf4071f369f1799d0491492ab3c5d552ec19fb548fac13195",
    },
    Part {
        name: "en_US-libritts_r-medium.onnx.json",
        size: 20_123,
        sha256: "b471dc60d2d8335e819c393d196d6fbf792817f40051257b269878505bc9afb3",
    },
];

pub fn are_installed(paths: &Paths) -> bool {
    let folder = paths.voices();
    FILES.iter().all(|part| folder.join(part.name).is_file())
}

/// `progress` is called with values from 0 to 1.
pub fn install(paths: &Paths, progress: &dyn Fn(f32)) -> Result<()> {
    let agent = agent();
    let open = |part: &Part| -> io::Result<Box<dyn Read>> {
        let response = agent.get(format!("{BASE_URL}{}", part.name)).call();
        let body = response.map_err(io::Error::other)?.into_body();
        Ok(Box::new(body.into_reader()))
    };
    let result = fetch(&paths.voices(), &FILES, open, progress);
    if result.is_err() {
        tidy(&paths.voices());
    }
    result
}

/// Moves all files into place once they're complete.
fn fetch(
    folder: &Path,
    parts: &[Part],
    open: impl Fn(&Part) -> io::Result<Box<dyn Read>>,
    progress: &dyn Fn(f32),
) -> Result<()> {
    let _lock = lock(folder)?;
    let size: u64 = parts.iter().map(|part| part.size).sum();
    let write = || -> io::Result<()> {
        let new = TempDir::with_prefix_in(TEMPORARY_PREFIX, folder)?;
        let mut before = 0;
        for part in parts {
            let done = |count: u64| progress(((before + count) as f32 / size as f32).min(1.));
            let mut source = Counted::<Sha256>::new(open(part)?, &done);
            let mut file = fs::File::create(new.path().join(part.name))?;
            io::copy(&mut source, &mut file)?;
            file.flush()?;
            source.check(part.sha256)?;
            before += part.size;
        }
        for part in parts {
            fs::rename(new.path().join(part.name), folder.join(part.name))?;
        }
        Ok(())
    };
    write().map_err(|error| Error::Voices(error.to_string()))
}

/// Keeps any other models the user has put there.
pub fn remove(paths: &Paths) -> Result<()> {
    let folder = paths.voices();
    let lock = lock(&folder)?;
    for part in FILES {
        match fs::remove_file(folder.join(part.name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(error).context(|| format!("removing {}", part.name));
            }
            _ => {}
        }
    }
    drop(lock);
    tidy(&folder);
    Ok(())
}

/// Chambers use the folder as long as it exists.
fn tidy(folder: &Path) {
    let is_lock = |entry: &fs::DirEntry| entry.file_name() == ".lock";
    let is_empty =
        fs::read_dir(folder).is_ok_and(|mut all| all.all(|e| e.is_ok_and(|e| is_lock(&e))));
    if is_empty {
        // It doesn't matter if this fails.
        let _ = fs::remove_file(folder.join(".lock"));
        let _ = fs::remove_dir(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_only_kept_if_it_is_whole() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("voices");
        // The checksum of "hi".
        let part = Part {
            name: "model",
            size: 2,
            sha256: "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4",
        };
        let parts = [part];
        let fetch = |data: &'static [u8]| fetch(&folder, &parts, |_| Ok(Box::new(data)), &|_| {});
        assert!(fetch(b"h").is_err());
        assert!(!folder.join("model").exists());
        fetch(b"hi").unwrap();
        assert_eq!(fs::read(folder.join("model")).unwrap(), b"hi");
        tidy(&folder);
        assert!(folder.exists());
    }

    #[test]
    fn removing_keeps_other_models() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let folder = paths.voices();
        fs::create_dir_all(&folder).unwrap();
        for part in FILES {
            fs::write(folder.join(part.name), "").unwrap();
        }
        fs::write(folder.join("other.onnx"), "").unwrap();
        assert!(are_installed(&paths));
        remove(&paths).unwrap();
        assert!(!are_installed(&paths) && folder.join("other.onnx").exists());
        fs::remove_file(folder.join("other.onnx")).unwrap();
        remove(&paths).unwrap();
        assert!(!folder.exists());
    }
}
