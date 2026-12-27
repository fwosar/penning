use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use crate::config::Config;
use crate::launch::{Launch, Program};
use crate::paths::Paths;
use crate::{Context, Error, Result, chamber};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Components,
    Fonts,
    Settings,
    Apps,
    Benchmarks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verb {
    pub name: String,
    pub category: Category,
    pub title: String,
}

pub fn verbs(paths: &Paths, proton: &str) -> Result<Vec<Verb>> {
    let script = paths.proton(proton)?.join("protonfixes/winetricks");
    let text = fs::read_to_string(&script).context(|| format!("reading {}", script.display()))?;
    Ok(parse(&text))
}

/// Parses the verb descriptions in the script: `key="value"` lines after the
/// name and category, all but the last ending in a backslash.
fn parse(script: &str) -> Vec<Verb> {
    let mut lines = script.lines();
    let mut verbs = Vec::new();
    while let Some(line) = lines.next() {
        let Some(head) = line.strip_prefix("w_metadata ") else {
            continue;
        };
        let mut words = head.split_whitespace();
        let (Some(name), Some(category)) = (words.next(), words.next()) else {
            continue;
        };
        let category = match category {
            "dlls" => Category::Components,
            "fonts" => Category::Fonts,
            "settings" => Category::Settings,
            "apps" => Category::Apps,
            "benchmarks" => Category::Benchmarks,
            _ => continue,
        };
        let (mut title, mut manual) = (None, false);
        let mut more = head.ends_with('\\');
        while more && let Some(line) = lines.next() {
            more = line.ends_with('\\');
            let line = line.trim_end_matches('\\').trim();
            let value = |key: &str| {
                line.strip_prefix(key)?
                    .strip_prefix("=\"")?
                    .strip_suffix('"')
            };
            title = title.or(value("title"));
            manual |= value("media") == Some("manual_download");
        }
        // Winetricks has no window here, so it can't ask for a file.
        if manual {
            continue;
        }
        verbs.push(Verb {
            name: name.into(),
            category,
            title: title.unwrap_or(name).replace('\\', ""),
        });
    }
    verbs
}

pub fn installed(paths: &Paths, chamber: &str) -> Result<BTreeSet<String>> {
    let log = paths.chamber(chamber)?.join("prefix/winetricks.log");
    match fs::read(&log) {
        Ok(text) => Ok(String::from_utf8_lossy(&text)
            .lines()
            .map(|line| line.trim().to_string())
            .collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e).context(|| format!("reading {}", log.display())),
    }
}

/// If this process exits, the installation continues.
pub fn install(paths: &Paths, chamber: &str, config: &Config, verb: &Verb) -> Result<()> {
    if !config.network && verb.category != Category::Settings {
        return Err(Error::Refused(format!(
            "{} has no network access, which {} needs",
            config.title(chamber),
            verb.name
        )));
    }
    let log = paths.runtime(chamber)?.winetricks;
    let launch = Launch {
        chamber: chamber.into(),
        config: config.clone(),
        program: Program::Winetricks(vec![verb.name.clone()]),
        detached: true,
    };
    match chamber::run_logged(paths, &launch, &log)? {
        0 => Ok(()),
        _ => Err(Error::Refused(failure(&verb.name, &log))),
    }
}

fn failure(verb: &str, log: &Path) -> String {
    format!("{verb} could not be installed, see {}", log.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbs_are_read_from_the_script() {
        let script = r#"
w_metadata()
{
}
w_metadata one dlls \
    title_uk="Один" \
    title="The \"first\" one" \
    media="download"

load_one() { title="no"; }
w_metadata vd=off settings \
    title="Disable virtual desktop"
w_metadata disc apps \
    title="From a disc" \
    media="manual_download" \
    file1="a.exe"
w_metadata bare fonts
"#;
        let verb = |name: &str, category, title: &str| Verb {
            name: name.into(),
            category,
            title: title.into(),
        };
        assert_eq!(
            parse(script),
            [
                verb("one", Category::Components, "The \"first\" one"),
                verb("vd=off", Category::Settings, "Disable virtual desktop"),
                verb("bare", Category::Fonts, "bare"),
            ]
        );
    }
}
