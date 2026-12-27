use std::fs;
use std::io;
use std::path::Path;

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::Sha512;
use tempfile::TempDir;

use crate::config::{Config, LATEST, chambers, title};
use crate::download::{Counted, TEMPORARY_PREFIX, agent, lock};
use crate::paths::{Paths, version_key};
use crate::{Context, Error, Result, chamber};

const RELEASES: &str = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases";
const DOWNLOADS: &str = "https://github.com/GloriousEggroll/proton-ge-custom/releases/download/";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name")]
    pub version: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
}

impl Release {
    /// The archive and its checksum. Older releases don't name an architecture.
    fn files(&self) -> Option<(&Asset, &Asset)> {
        let find = |suffix: &str| {
            let names = [
                format!("{}-x86_64{suffix}", self.version),
                format!("{}{suffix}", self.version),
            ];
            names
                .iter()
                .find_map(|name| self.assets.iter().find(|asset| asset.name == *name))
                .filter(|asset| asset.browser_download_url.starts_with(DOWNLOADS))
        };
        Some((find(".tar.gz")?, find(".sha512sum")?))
    }
}

fn failed(error: impl ToString) -> Error {
    Error::Proton(error.to_string())
}

pub fn release(version: Option<&str>) -> Result<Release> {
    let which = match version {
        None => "latest".to_string(),
        Some(version) if is_name(version) => format!("tags/{version}"),
        Some(version) => return Err(failed(format!("“{version}” is not a version"))),
    };
    let mut response = agent()
        .get(format!("{RELEASES}/{which}"))
        .call()
        .map_err(failed)?;
    response.body_mut().read_json().map_err(failed)
}

pub fn releases() -> Result<Vec<Release>> {
    let mut response = agent()
        .get(format!("{RELEASES}?per_page=30"))
        .call()
        .map_err(failed)?;
    let mut releases: Vec<Release> = response.body_mut().read_json().map_err(failed)?;
    releases.retain(|release| is_name(&release.version) && release.files().is_some());
    Ok(releases)
}

/// Newest first.
pub fn versions(installed: &[String], releases: &[Release]) -> Vec<(String, Option<Release>)> {
    let mut versions: Vec<_> = installed.iter().map(|name| (name.clone(), None)).collect();
    for release in releases {
        if !versions.iter().any(|(name, _)| *name == release.version) {
            versions.push((release.version.clone(), Some(release.clone())));
        }
    }
    versions.sort_by_key(|(name, _)| std::cmp::Reverse(version_key(name)));
    versions
}

/// Version names are used as folder names.
fn is_name(version: &str) -> bool {
    version.starts_with(|c: char| c.is_ascii_alphanumeric())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

/// `progress` is called with values from 0 to 1.
pub fn install(paths: &Paths, release: &Release, progress: &dyn Fn(f32)) -> Result<()> {
    let (archive, sums) = release
        .files()
        .filter(|_| is_name(&release.version))
        .ok_or_else(|| failed(format!("{} has no usable download", release.version)))?;
    let agent = agent();
    let open = |asset: &Asset| agent.get(&asset.browser_download_url).call();
    let sums = open(sums)
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(failed)?;
    let expected = sums.split_whitespace().next().unwrap_or_default();
    let body = open(archive).map_err(failed)?.into_body().into_reader();
    let size = archive.size.max(1) as f32;
    let progress = |count: u64| progress((count as f32 / size).min(1.));
    let source = Counted::new(Box::new(body), &progress);
    unpack(
        paths.proton_folder().as_path(),
        &release.version,
        source,
        expected,
    )
}

/// Unpacks into a temporary folder, which only becomes the version once it's
/// complete and the checksum matches.
fn unpack(folder: &Path, version: &str, mut source: Counted<Sha512>, expected: &str) -> Result<()> {
    let _lock = lock(folder)?;
    let target = folder.join(version);
    if target.exists() {
        return Err(Error::Refused(format!("{version} is already installed")));
    }
    let write = || -> io::Result<()> {
        let new = TempDir::with_prefix_in(TEMPORARY_PREFIX, folder)?;
        tar::Archive::new(GzDecoder::new(&mut source)).unpack(&new)?;
        // The archive can end before the file does.
        io::copy(&mut source, &mut io::sink())?;
        source.check(expected)?;
        let content = fs::read_dir(&new)?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.join("proton").is_file())
            .ok_or_else(|| io::Error::other("the archive has no Proton in it"))?;
        fs::rename(content, &target)
    };
    write().map_err(failed)
}

pub fn newer(paths: &Paths) -> Result<Option<Release>> {
    let release = release(None)?;
    let installed = paths.proton_versions()?;
    let newest = installed.last().map(|version| version_key(version));
    let is_newer = newest.is_none_or(|newest| version_key(&release.version) > newest);
    Ok(is_newer.then_some(release))
}

/// Returns the version's name, or `None` if it was already installed.
pub fn update(paths: &Paths, progress: &dyn Fn(f32)) -> Result<Option<String>> {
    let Some(release) = newer(paths)? else {
        return Ok(None);
    };
    install(paths, &release, progress)?;
    Ok(Some(release.version))
}

pub fn unused<'a>(
    installed: &[String],
    configs: impl IntoIterator<Item = &'a Config>,
) -> Vec<String> {
    let mut unused = installed.to_vec();
    // Chambers without a fixed version use the newest one.
    unused.pop();
    for config in configs {
        unused.retain(|version| *version != config.proton || config.proton == LATEST);
    }
    unused
}

pub fn remove(paths: &Paths, version: &str) -> Result<()> {
    let installed = paths.proton_versions()?;
    if !installed.iter().any(|other| other == version) {
        return Err(Error::ProtonMissing(version.into()));
    }
    let mut configs = Vec::new();
    for name in chambers(paths)? {
        // The chamber may have been started when this was the newest version.
        if chamber::is_running(paths, &name)? {
            let title = title(paths, &name);
            return Err(Error::Refused(format!("close {title} first")));
        }
        configs.push(Config::load(paths, &name)?);
    }
    if !unused(&installed, &configs).iter().any(|v| v == version) {
        return Err(Error::Refused(format!("{version} is still used")));
    }
    let folder = paths.proton_folder();
    let _lock = lock(&folder)?;
    let context = || format!("removing {version}");
    // Move it away first, so there's never a half-deleted version.
    let old = TempDir::with_prefix_in(TEMPORARY_PREFIX, &folder).context(context)?;
    fs::rename(folder.join(version), old.path().join(version)).context(context)?;
    old.close().context(context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use sha2::Digest;

    #[test]
    fn versions_are_listed_once_and_the_newest_first() {
        let release = |version: &str| Release {
            version: version.into(),
            assets: Vec::new(),
        };
        let installed = ["GE-Proton9-1".to_string(), "GE-Proton11-2".to_string()];
        let releases = ["GE-Proton11-10", "GE-Proton11-2", "GE-Proton10-4"].map(release);
        let versions = versions(&installed, &releases);
        let shown: Vec<_> = versions
            .iter()
            .map(|(name, release)| (name.as_str(), release.is_none()))
            .collect();
        let expected = [
            ("GE-Proton11-10", false),
            ("GE-Proton11-2", true),
            ("GE-Proton10-4", false),
            ("GE-Proton9-1", true),
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_release_is_unpacked_only_if_it_is_whole() {
        let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_mode(0o755);
        archive
            .append_data(&mut header, "GE-1-x86_64/proton", &b"hi"[..])
            .unwrap();
        let archive = archive.into_inner().unwrap().finish().unwrap();
        let hash = Sha512::digest(&archive);
        let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();

        let dir = tempfile::tempdir().unwrap();
        let unpack = |data: &[u8]| {
            let source = Counted::new(Box::new(io::Cursor::new(data.to_vec())), &|_| {});
            unpack(dir.path(), "GE-1", source, &hash)
        };
        let mut damaged = archive.clone();
        damaged.push(0);
        assert!(unpack(&damaged).is_err());
        assert!(unpack(&archive[..20]).is_err());
        // Only the lock file.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        fs::create_dir(dir.path().join(".new-old")).unwrap();
        unpack(&archive).unwrap();
        assert_eq!(fs::read(dir.path().join("GE-1/proton")).unwrap(), b"hi");
        assert!(unpack(&archive).is_err());
        assert!(!dir.path().join(".new-old").exists());
    }

    #[test]
    fn versions_in_use_are_kept() {
        let installed = ["1", "2", "3"].map(String::from);
        let config = |proton: &str| Config {
            proton: proton.into(),
            ..Config::default()
        };
        assert_eq!(unused(&installed, &[config(LATEST)]), ["1", "2"]);
        assert_eq!(unused(&installed, &[config("1"), config("3")]), ["2"]);
        assert!(unused(&[], &[config(LATEST)]).is_empty());
    }

    #[test]
    fn versions_cannot_leave_their_folder() {
        assert!(is_name("GE-Proton11-20"));
        for name in ["", "..", ".x", "a/b", "../a"] {
            assert!(!is_name(name), "{name:?} was accepted");
        }
    }
}
