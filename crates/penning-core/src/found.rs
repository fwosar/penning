use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::config::{Config, Shortcut};
use crate::launch::find_file;
use crate::paths::Paths;

/// Shortcuts are small. Anything larger isn't one.
const MAX_SHORTCUT_BYTES: u64 = 1024 * 1024;
const MAX_SEARCH_DEPTH: usize = 6;

pub fn programs(paths: &Paths, chamber: &str, config: &Config) -> Result<Vec<Shortcut>> {
    let prefix = paths.chamber(chamber)?.join("prefix");
    let mut found: Vec<Shortcut> = Vec::new();
    for file in shortcuts(&prefix.join("drive_c")) {
        let Some(program) = read(&file, &prefix) else {
            continue;
        };
        let same = |other: &Shortcut| {
            other.path.to_lowercase() == program.path.to_lowercase()
                && other.arguments == program.arguments
        };
        if !found.iter().any(same) && !config.programs.iter().any(same) {
            found.push(program);
        }
    }
    found.sort_by_key(|program| program.name.to_lowercase());
    Ok(found)
}

fn shortcuts(drive: &Path) -> Vec<PathBuf> {
    let menu = "Microsoft/Windows/Start Menu";
    let mut files = Vec::new();
    collect(
        &drive.join("ProgramData").join(menu),
        MAX_SEARCH_DEPTH,
        &mut files,
    );
    let users = fs::read_dir(drive.join("users")).into_iter().flatten();
    for user in users.flatten() {
        // Wine links some user folders to other places. Count each one only
        // once.
        if user.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect(&user.path().join("Desktop"), 1, &mut files);
            let roaming = user.path().join("AppData/Roaming");
            collect(&roaming.join(menu), MAX_SEARCH_DEPTH, &mut files);
        }
    }
    files
}

fn collect(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let extension = path.extension().map(|e| e.to_ascii_lowercase());
        if kind.is_dir() && depth > 1 {
            collect(&path, depth - 1, files);
        } else if kind.is_file() && extension.is_some_and(|e| e == "lnk") {
            files.push(path);
        }
    }
}

fn read(file: &Path, prefix: &Path) -> Option<Shortcut> {
    if fs::metadata(file).ok()?.len() > MAX_SHORTCUT_BYTES {
        return None;
    }
    let (path, arguments) = parse(&fs::read(file).ok()?)?;
    let name = file.file_stem()?.to_string_lossy().into_owned();
    let lower = path.to_lowercase();
    let program = lower.rsplit('\\').next()?;
    let ordinary = program.ends_with(".exe")
        && !program.starts_with("unins")
        && !name.to_lowercase().starts_with("uninstall")
        && !lower.starts_with(r"c:\windows\");
    // Shortcuts can outlive their programs.
    let there = find_file(path.as_ref(), prefix)
        .ok()
        .flatten()
        .is_some_and(|file| file.is_file());
    (ordinary && there).then(|| Shortcut {
        arguments: split(&arguments),
        ..Shortcut::new(name, path)
    })
}

/// Splits arguments like most Windows programs do. Escaped quotes aren't
/// supported, but shortcuts hardly ever have them.
fn split(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// See [MS-SHLLINK].
fn parse(data: &[u8]) -> Option<(String, String)> {
    const ID_LIST: u32 = 1;
    const INFO: u32 = 1 << 1;
    const NAME: u32 = 1 << 2;
    const RELATIVE_PATH: u32 = 1 << 3;
    const FOLDER: u32 = 1 << 4;
    const ARGUMENTS: u32 = 1 << 5;
    const UNICODE: u32 = 1 << 7;
    const HEADER: usize = 0x4c;

    if u32_at(data, 0)? != HEADER as u32 {
        return None;
    }
    let flags = u32_at(data, 20)?;
    let mut at = HEADER;
    if flags & ID_LIST != 0 {
        at += 2 + usize::from(u16_at(data, at)?);
    }
    if flags & INFO == 0 {
        // These point to something that isn't a file.
        return None;
    }
    let size = u32_at(data, at)? as usize;
    let info = data.get(at..at.checked_add(size)?)?;
    at += size;
    // Whether it has a path on a drive and not just on the network.
    if u32_at(info, 8)? & 1 == 0 {
        return None;
    }
    let wide = (u32_at(info, 4)? >= 0x24)
        .then(|| u32_at(info, 28))
        .flatten()
        .and_then(|start| {
            let units = utf16(info.get(start as usize..)?);
            let text: Vec<u16> = units.take_while(|&unit| unit != 0).collect();
            Some(String::from_utf16_lossy(&text))
        });
    let path = match wide {
        Some(path) if !path.is_empty() => path,
        _ => {
            let path = info.get(u32_at(info, 16)? as usize..)?;
            let path = path.split(|&byte| byte == 0).next()?;
            path.iter().copied().map(latin1).collect()
        }
    };
    let mut arguments = String::new();
    for part in [NAME, RELATIVE_PATH, FOLDER, ARGUMENTS] {
        if flags & part == 0 {
            continue;
        }
        let length = usize::from(u16_at(data, at)?);
        at += 2;
        let unit = if flags & UNICODE != 0 { 2 } else { 1 };
        let text = data.get(at..at + length * unit)?;
        at += length * unit;
        if part == ARGUMENTS {
            arguments = if unit == 2 {
                String::from_utf16_lossy(&utf16(text).collect::<Vec<_>>())
            } else {
                text.iter().copied().map(latin1).collect()
            };
        }
    }
    let arguments = arguments.trim_end_matches('\0').trim().to_string();
    Some((path, arguments))
}

fn utf16(data: &[u8]) -> impl Iterator<Item = u16> {
    let units = data.as_chunks::<2>().0.iter();
    units.map(|unit| u16::from_le_bytes(*unit))
}

/// Good enough for the code page of most systems.
fn latin1(byte: u8) -> char {
    char::from(byte)
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(path: &str, arguments: &str) -> Vec<u8> {
        let mut data = vec![0; 0x4c];
        data[0] = 0x4c;
        data[20] = 0x02 | 0x04 | 0x20 | 0x80;
        let info = [28 + path.len() as u32 + 1, 28, 1, 28, 28, 0, 0];
        data.extend(info.iter().flat_map(|n| n.to_le_bytes()));
        data.extend(path.bytes().chain([0]));
        for text in ["Play it", arguments] {
            data.extend((text.len() as u16).to_le_bytes());
            data.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        }
        data
    }

    #[test]
    fn installed_programs_are_found_once() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let drive = paths.chamber("a").unwrap().join("prefix/drive_c");
        let menu = drive.join("ProgramData/Microsoft/Windows/Start Menu/Programs/Game");
        let desktop = drive.join("users/Public/Desktop");
        for folder in [&menu, &desktop, &drive.join("Game")] {
            fs::create_dir_all(folder).unwrap();
        }
        for file in ["Game.exe", "unins000.exe"] {
            fs::write(drive.join("Game").join(file), "").unwrap();
        }
        let game = link(r"C:\Game\Game.exe", r#"--mode "two words""#);
        fs::write(menu.join("The Game.lnk"), &game).unwrap();
        fs::write(desktop.join("The Game.LNK"), &game).unwrap();
        fs::write(menu.join("Remove.lnk"), link(r"C:\Game\unins000.exe", "")).unwrap();
        fs::write(menu.join("Gone.lnk"), link(r"C:\Game\gone.exe", "")).unwrap();
        fs::write(menu.join("Broken.lnk"), &game[..90]).unwrap();

        let mut config = Config::default();
        let found = programs(&paths, "a", &config).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "The Game");
        assert_eq!(found[0].path, r"C:\Game\Game.exe");
        assert_eq!(found[0].arguments, ["--mode", "two words"]);
        config.add(found[0].clone()).unwrap();
        assert!(programs(&paths, "a", &config).unwrap().is_empty());
    }

    #[test]
    fn broken_shortcuts_do_no_harm() {
        let whole = link(r"C:\a.exe", "x");
        for length in 0..whole.len() {
            assert_eq!(parse(&whole[..length]), None, "{length}");
        }
        let mut data = whole;
        for index in 0..data.len() {
            let before = std::mem::replace(&mut data[index], 0xff);
            let _ = parse(&data);
            data[index] = before;
        }
    }
}
