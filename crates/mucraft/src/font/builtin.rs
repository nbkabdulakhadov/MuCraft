//! The fonts that the program brings along, for systems that have none:
//! Liberation, with the widths of Arial, Times New Roman and Courier New, and
//! DejaVu Sans for signs. Their licences are in `THIRD_PARTY.md`.

use super::data::FontData;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What paths of these fonts start with.
const FOLDER: &str = "builtin:";

struct File {
    name: &'static str,
    packed: &'static [u8],
    data: OnceLock<Option<FontData>>,
}

macro_rules! file {
    ($name:literal) => {
        File { name: concat!($name, ".ttf"), packed: include_bytes!(concat!("../../data/fonts/", $name, ".woff2")), data: OnceLock::new() }
    };
}

static FILES: [File; 13] = [
    file!("LiberationMono-Regular"),
    file!("LiberationMono-Bold"),
    file!("LiberationMono-Italic"),
    file!("LiberationMono-BoldItalic"),
    file!("LiberationSans-Regular"),
    file!("LiberationSans-Bold"),
    file!("LiberationSans-Italic"),
    file!("LiberationSans-BoldItalic"),
    file!("LiberationSerif-Regular"),
    file!("LiberationSerif-Bold"),
    file!("LiberationSerif-Italic"),
    file!("LiberationSerif-BoldItalic"),
    file!("DejaVuSans"),
];

/// The names of the files and paths that [`super::data::open`] takes.
pub fn files() -> impl Iterator<Item = (&'static str, PathBuf)> {
    FILES.iter().map(|f| (f.name, PathBuf::from(format!("{FOLDER}{}", f.name))))
}

/// The font at a path that [`files`] gave, unpacked once.
pub(super) fn open(path: &Path) -> Option<FontData> {
    let name = path.to_str()?.strip_prefix(FOLDER)?;
    let f = FILES.iter().find(|f| f.name == name)?;
    f.data.get_or_init(|| super::woff2::unpack(f.packed).map(FontData::from)).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::sfnt::SfntFont;

    #[test]
    fn they_are_what_they_are_called() {
        for (name, path) in files() {
            let f = SfntFont::parse(crate::font::data::open(&path).unwrap(), 0).unwrap();
            let family = f.family_name().unwrap().replace(' ', "");
            assert!(name.starts_with(&family), "{name}: {family}");
            for c in "Az09ÄßЖґΩ•€–".chars() {
                assert!(f.lookup_unicode(c as u32).is_some_and(|g| g != 0), "{name} has no {c}");
            }
        }
        assert!(crate::font::data::open(Path::new("builtin:None.ttf")).is_err());
    }
}
