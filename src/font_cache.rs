//! Remembers which installed fonts the interface uses and how the desktop draws text. To find the
//! fonts, the headers of all font files are read, which is most of a start with cold files. The
//! desktop portal answers late while the desktop itself starts.
//!
//! A start uses what is remembered if the files are unchanged, and [`Kept::check`] looks again
//! later. The text of the first frames can thus look as before, in the first start after a change.
//! Only Linux says which file is behind a font's data, so nothing is remembered elsewhere.

use crate::config::AppConfig;
use egui::epaint::text::{FontData, FontDefinitions, FontTweak, VariationCoords};
use egui::FontFamily;
use fastframe_fonts::{FontSetup, Primary};
use fastframe_text::{Hinting, TextRendering};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

const FILE: &str = "fonts.json";
/// Raise this when the meaning of a field of [`Kept`] changes.
const FORMAT: u32 = 1;

/// The fonts of [`crate::theme::fonts_of`] without their data, and the answer of
/// [`fastframe_text::detect`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// What the choice depends on, apart from the installed fonts and their configuration.
    key: String,
    /// The strength of hinting, antialiasing and positions between pixels.
    rendering: (u8, bool, bool),
    fonts: BTreeMap<String, Origin>,
    /// The families, with their fonts in order. The two of egui have an empty first field.
    families: Vec<(String, String, Vec<String>)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Origin {
    /// Part of the app, under the same name.
    Included,
    File { path: PathBuf, stamp: Stamp, index: u32, scale: f32, coords: Vec<([u8; 4], f32)> },
}

/// Changes when a file does.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Stamp {
    len: u64,
    modified_ns: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self { len: metadata.len(), modified_ns: modified.as_nanos().try_into().ok()? })
    }
}

const HINTING: [Hinting; 4] = [Hinting::None, Hinting::Slight, Hinting::Medium, Hinting::Full];

fn key() -> String {
    // The language decides which of the Chinese, Japanese and Korean fonts comes first.
    let language = ["LC_ALL", "LC_CTYPE", "LC_MESSAGES", "LANG", "LANGUAGE"]
        .map(|name| std::env::var(name).unwrap_or_default());
    format!("{FORMAT} {} {}", env!("CARGO_PKG_VERSION"), language.join(" "))
}

fn included() -> FontDefinitions {
    FontSetup::default().primary(Primary::Inter).system_fallbacks(false).definitions()
}

fn folder() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(AppConfig::aot_cache_dir_opt()?.parent()?.to_owned())
}

/// The remembered fonts, or `None` if they have to be looked for.
pub fn load() -> Option<(Kept, FontDefinitions)> {
    load_from(&folder()?, &key())
}

fn load_from(folder: &Path, key: &str) -> Option<(Kept, FontDefinitions)> {
    let kept: Kept = serde_json::from_slice(&std::fs::read(folder.join(FILE)).ok()?).ok()?;
    if kept.key != key {
        return None;
    }
    let fonts = kept.definitions()?;
    Some((kept, fonts))
}

/// Remembers the results of [`crate::theme::fonts_of`] and [`fastframe_text::detect`].
pub fn save(fonts: &FontDefinitions, rendering: &TextRendering) {
    if let Some(folder) = folder() {
        save_to(&folder, Kept::of(fonts, rendering, key()).as_ref());
    }
}

fn save_to(folder: &Path, kept: Option<&Kept>) {
    let result = match kept.map(serde_json::to_vec) {
        Some(Ok(bytes)) => crate::session::write_private(folder, FILE, &bytes),
        Some(Err(err)) => Err(err.into()),
        None => match std::fs::remove_file(folder.join(FILE)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        },
    };
    if let Err(err) = result {
        log::warn!("could not remember the fonts: {err}");
    }
}

impl Kept {
    /// `None` if the origin of a font is unknown.
    fn of(fonts: &FontDefinitions, rendering: &TextRendering, key: String) -> Option<Self> {
        let included = included();
        let files = mapped_files();
        let origin = |name: &str, data: &FontData| {
            let is_same = |other: &Arc<FontData>| {
                std::ptr::eq(other.bytes(), data.bytes()) && other.index == data.index && other.tweak == data.tweak
            };
            if included.font_data.get(name).is_some_and(is_same) {
                return Some(Origin::Included);
            }
            let path = files.get(&(data.bytes().as_ptr() as usize))?;
            let stamp = Stamp::of(path).filter(|stamp| stamp.len == data.bytes().len() as u64)?;
            let FontTweak { scale, ref coords, .. } = data.tweak;
            let is_all = data.tweak == FontTweak { scale, coords: coords.clone(), ..Default::default() };
            let coords = coords.as_ref().iter().map(|(tag, value)| (tag.to_be_bytes(), *value)).collect();
            is_all.then(|| Origin::File { path: path.clone(), stamp, index: data.index, scale, coords })
        };
        let families = fonts.families.iter().map(|(family, names)| {
            let (kind, name) = match family {
                FontFamily::Proportional => ("", "proportional"),
                FontFamily::Monospace => ("", "monospace"),
                FontFamily::Name(name) => ("name", &**name),
            };
            (kind.to_owned(), name.to_owned(), names.clone())
        });
        let hinting = HINTING.iter().position(|hinting| *hinting == rendering.hinting)? as u8;
        Some(Self {
            key,
            rendering: (hinting, rendering.antialias, rendering.subpixel_positioning),
            families: families.collect(),
            fonts: fonts
                .font_data
                .iter()
                .map(|(name, data)| Some((name.clone(), origin(name, data)?)))
                .collect::<Option<_>>()?,
        })
    }

    pub fn rendering(&self) -> TextRendering {
        let (hinting, antialias, subpixel_positioning) = self.rendering;
        TextRendering {
            hinting: HINTING.get(usize::from(hinting)).copied().unwrap_or_default(),
            antialias,
            subpixel_positioning,
            ..TextRendering::platform_default()
        }
    }

    /// `None` if a file is not the one from before.
    fn definitions(&self) -> Option<FontDefinitions> {
        let included = included();
        let mut files: BTreeMap<&Path, &'static [u8]> = BTreeMap::new();
        let mut font_data = BTreeMap::new();
        for (name, origin) in &self.fonts {
            let data = match origin {
                Origin::Included => included.font_data.get(name)?.clone(),
                Origin::File { path, stamp, index, scale, coords } => {
                    let bytes = match files.get(path.as_path()) {
                        Some(bytes) => *bytes,
                        None if Stamp::of(path)? == *stamp => map(path)?,
                        None => return None,
                    };
                    files.insert(path, bytes);
                    if bytes.len() as u64 != stamp.len {
                        return None;
                    }
                    let mut data = FontData::from_static(bytes);
                    data.index = *index;
                    data.tweak.scale = *scale;
                    data.tweak.coords = VariationCoords::new(coords.iter().map(|(tag, value)| (tag, *value)));
                    Arc::new(data)
                }
            };
            font_data.insert(name.clone(), data);
        }
        let mut families = BTreeMap::new();
        for (kind, name, names) in &self.families {
            if !names.iter().all(|name| font_data.contains_key(name)) {
                return None;
            }
            let family = match (kind.as_str(), name.as_str()) {
                ("", "proportional") => FontFamily::Proportional,
                ("", "monospace") => FontFamily::Monospace,
                ("name", name) => FontFamily::Name(name.into()),
                _ => return None,
            };
            families.insert(family, names.clone());
        }
        Some(FontDefinitions { font_data, families })
    }

    /// Looks for the fonts and asks the desktop again, and returns both if something is new. Reads all
    /// font files, so it is for a thread of low priority.
    pub fn check(&self) -> Option<(FontDefinitions, TextRendering)> {
        let (fonts, rendering) = (crate::theme::fonts_of(crate::theme::Face::Standard), fastframe_text::detect());
        let found = Kept::of(&fonts, &rendering, key());
        if found.as_ref() == Some(self) {
            return None;
        }
        if let Some(folder) = folder() {
            save_to(&folder, found.as_ref());
        }
        Some((fonts, rendering))
    }
}

/// Maps a file for the life of the process, as `fastframe-fonts` does.
#[cfg(not(target_arch = "wasm32"))]
fn map(path: &Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: the mapping is read-only and never removed. Package managers replace font files, and do
    // not write into them.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    Some(Box::leak(Box::new(map)))
}

#[cfg(target_arch = "wasm32")]
fn map(_path: &Path) -> Option<&'static [u8]> {
    None
}

/// The files that this process has mapped from their start, by address.
fn mapped_files() -> BTreeMap<usize, PathBuf> {
    let maps = if cfg!(target_os = "linux") { std::fs::read_to_string("/proc/self/maps") } else { Ok(String::new()) };
    let file = |line: &str| {
        // "7f0c4a000000-7f0c4a100000 r--p 00000000 00:1f 1234      /usr/share/fonts/a b.ttf"
        let (range, rest) = line.split_once(' ')?;
        let [_, offset, _, inode_and_path] = rest.splitn(4, ' ').collect::<Vec<_>>().try_into().ok()?;
        let path = &inode_and_path[inode_and_path.find('/')?..];
        let start = usize::from_str_radix(range.split_once('-')?.0, 16).ok()?;
        (offset.trim_start_matches('0').is_empty() && !path.ends_with(" (deleted)")).then(|| (start, path.into()))
    };
    maps.unwrap_or_default().lines().filter_map(file).collect()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let folder = std::env::temp_dir().join(format!("hexu-ui-font-cache-{}-{count}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const RENDERING: TextRendering = TextRendering {
        hinting: Hinting::Full,
        antialias: false,
        subpixel_positioning: false,
        coverage: fastframe_text::Coverage::Linear,
    };

    /// Fonts of the app and one of a file, whose name has a space.
    fn fonts(folder: &Path) -> (PathBuf, FontDefinitions) {
        let path = folder.join("a font.ttf");
        std::fs::write(&path, fastframe_fonts::INTER).unwrap();
        let mut fonts = included();
        let mut data = FontData::from_static(map(&path).unwrap());
        data.tweak.scale = 1.25;
        data.tweak.coords = VariationCoords::new([(b"wght", 500.0)]);
        fonts.font_data.insert("found".into(), Arc::new(data));
        fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "found".into());
        (path, fonts)
    }

    #[test]
    fn remembered_fonts_are_the_ones_that_were_found() {
        let folder = TempDir::new();
        let (_, fonts) = fonts(&folder.0);
        let kept = Kept::of(&fonts, &RENDERING, "key".into()).expect("all origins are known");
        assert!(matches!(kept.fonts["found"], Origin::File { .. }));
        save_to(&folder.0, Some(&kept));
        let (loaded, same) = load_from(&folder.0, "key").expect("nothing changed");
        assert_eq!(loaded, kept);
        assert_eq!(loaded.rendering(), RENDERING);
        assert!(same == fonts);
    }

    #[test]
    fn a_change_of_what_the_choice_depends_on_makes_a_new_search() {
        let folder = TempDir::new();
        let (path, fonts) = fonts(&folder.0);
        save_to(&folder.0, Kept::of(&fonts, &RENDERING, "key".into()).as_ref());
        let is_kept = |key: &str| load_from(&folder.0, key).is_some();
        assert!(is_kept("key"));
        assert!(!is_kept("other language or version"));

        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let set_modified = |time| std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        set_modified(modified + std::time::Duration::from_secs(1));
        assert!(!is_kept("key"), "changed at another time");
        set_modified(modified);
        assert!(is_kept("key"));

        // A new file, because the old one is mapped.
        let longer = folder.0.join("longer");
        std::fs::write(&longer, [fastframe_fonts::INTER, b"\0"].concat()).unwrap();
        std::fs::rename(&longer, &path).unwrap();
        set_modified(modified);
        assert!(!is_kept("key"), "has another length");
        std::fs::remove_file(&path).unwrap();
        assert!(!is_kept("key"), "is gone");
    }

    #[test]
    fn a_damaged_file_or_a_font_of_unknown_origin_is_not_used() {
        let folder = TempDir::new();
        let (_, mut fonts) = fonts(&folder.0);
        std::fs::write(folder.0.join(FILE), b"{\"key\":\"key\"").unwrap();
        assert!(load_from(&folder.0, "key").is_none());

        fonts.font_data.insert("read".into(), Arc::new(FontData::from_owned(fastframe_fonts::INTER.to_vec())));
        let kept = Kept::of(&fonts, &RENDERING, "key".into());
        assert!(kept.is_none());
        save_to(&folder.0, kept.as_ref());
        assert!(!folder.0.join(FILE).exists(), "the old choice is forgotten");
    }

    /// Whatever is installed here.
    #[test]
    fn the_fonts_of_this_computer_can_be_remembered() {
        let fonts = crate::theme::fonts_of(crate::theme::Face::Standard);
        let kept = Kept::of(&fonts, &fastframe_text::detect(), key()).expect("all origins are known");
        assert!(kept.definitions().expect("nothing changed") == fonts);
        assert!(kept.check().is_none());
        let other = Kept { rendering: (3, false, false), ..kept };
        assert!(other.check().is_some(), "the desktop draws text in another way");
    }
}
