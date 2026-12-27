use std::fs::{self, File};
use std::path::Path;

use object::LittleEndian as LE;
use object::pe::{self, ImageNtHeaders32, ImageNtHeaders64};
use object::read::pe::{ImageNtHeaders, PeFile, ResourceDirectoryEntryData};
use object::read::{ReadCache, ReadRef};

use crate::launch::find_file;
use crate::paths::Paths;

pub fn of(paths: &Paths, chamber: &str, path: &str) -> Option<Vec<u8>> {
    let prefix = paths.chamber(chamber).ok()?.join("prefix");
    read(&find_file(path.as_ref(), &prefix).ok()??)
}

/// Returns the largest version as `.ico` data, or `None` if the program has no
/// icon or isn't a Windows program.
pub fn read(program: &Path) -> Option<Vec<u8>> {
    // Opening a pipe would block until someone opens the other end.
    if !fs::metadata(program).ok()?.is_file() {
        return None;
    }
    let file = File::open(program).ok()?;
    // Games can be large, so only read the parts we need.
    let data = ReadCache::new(file);
    match object::FileKind::parse(&data).ok()? {
        object::FileKind::Pe32 => largest::<ImageNtHeaders32, _>(&data),
        object::FileKind::Pe64 => largest::<ImageNtHeaders64, _>(&data),
        _ => None,
    }
}

fn largest<'a, H: ImageNtHeaders, R: ReadRef<'a>>(data: R) -> Option<Vec<u8>> {
    let file = PeFile::<H, R>::parse(data).ok()?;
    let sections = file.section_table();
    let resources = file.data_directories().resource_directory(data, &sections);
    let resources = resources.ok()??;
    // Resources are looked up by type, then name, then language. Windows shows
    // the first icon group.
    let find = |kind: u16, id: Option<u16>| {
        let kinds = resources.root().ok()?;
        let kind = kinds
            .entries
            .iter()
            .find(|entry| entry.name_or_id().id() == Some(kind))?;
        let names = kind.data(resources).ok()?.table()?;
        let name = names
            .entries
            .iter()
            .find(|entry| id.is_none() || entry.name_or_id().id() == id)?;
        let entry = match name.data(resources).ok()? {
            ResourceDirectoryEntryData::Table(languages) => {
                languages.entries.first()?.data(resources).ok()?.data()?
            }
            ResourceDirectoryEntryData::Data(entry) => entry,
        };
        let address = entry.offset_to_data.get(LE);
        let content = sections.pe_data_at(data, address)?;
        content.get(..entry.size.get(LE) as usize)
    };
    let group = find(pe::RT_GROUP_ICON, None)?;
    let count = usize::from(u16::from_le_bytes([*group.get(4)?, *group.get(5)?]));
    let best = group
        .get(6..)?
        .as_chunks::<14>()
        .0
        .iter()
        .take(count)
        // A width of 0 means 256. If sizes are equal, prefer more colours.
        .max_by_key(|icon| {
            let width = if icon[0] == 0 {
                256
            } else {
                u16::from(icon[0])
            };
            (width, u16::from_le_bytes([icon[6], icon[7]]))
        })?;
    let image = find(pe::RT_ICON, Some(u16::from_le_bytes([best[12], best[13]])))?;

    let mut icon = vec![0, 0, 1, 0, 1, 0];
    icon.extend(&best[..8]);
    icon.extend((image.len() as u32).to_le_bytes());
    icon.extend(22_u32.to_le_bytes());
    icon.extend(image);
    Some(icon)
}
