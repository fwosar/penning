use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use rustix::fs::{FlockOperation, flock};
use sha2::Digest;
use ureq::Agent;

use crate::{Context, Error, Result};

/// Marks folders that are incomplete or about to be deleted.
pub(crate) const TEMPORARY_PREFIX: &str = ".new-";

pub(crate) fn agent() -> Agent {
    // No overall timeout. The files are large and connections can be slow.
    Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// Only one Penning may change the folder at a time. Also cleans up after
/// interrupted runs.
pub(crate) fn lock(folder: &Path) -> Result<File> {
    let context = || format!("changing {}", folder.display());
    fs::create_dir_all(folder).context(context)?;
    let file = File::create(folder.join(".lock")).context(context)?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(rustix::io::Errno::WOULDBLOCK) => {
            let reason = "something else is being installed or removed";
            return Err(Error::Refused(reason.into()));
        }
        Err(e) => return Err(io::Error::from(e)).context(context),
    }
    for entry in fs::read_dir(folder).context(context)?.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(TEMPORARY_PREFIX)
        {
            fs::remove_dir_all(entry.path()).context(context)?;
        }
    }
    Ok(file)
}

pub(crate) struct Counted<'a, H> {
    inner: Box<dyn Read + 'a>,
    hash: H,
    count: u64,
    progress: &'a dyn Fn(u64),
}

impl<'a, H: Digest> Counted<'a, H> {
    pub fn new(inner: Box<dyn Read + 'a>, progress: &'a dyn Fn(u64)) -> Self {
        Self {
            inner,
            hash: H::new(),
            count: 0,
            progress,
        }
    }

    pub fn check(self, expected: &str) -> io::Result<()> {
        let hash = self.hash.finalize();
        let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        if hash.eq_ignore_ascii_case(expected) {
            Ok(())
        } else {
            Err(io::Error::other("the download is damaged"))
        }
    }
}

impl<H: Digest> Read for Counted<'_, H> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.hash.update(&buffer[..read]);
        self.count += read as u64;
        (self.progress)(self.count);
        Ok(read)
    }
}
