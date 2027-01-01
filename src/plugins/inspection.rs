//! Local plugin metadata and on-demand screenshots. Workers never borrow the UI cache.

use super::{Gallery, Metadata, PluginListItem, SourceIdentity};
use crossbeam_channel::{Receiver, bounded};
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Revision(u64);

impl Default for Revision {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl PluginListItem {
    pub fn revision<'a>(&'a self, local: Option<&'a Local>) -> Option<&'a str> {
        self.installation.as_ref()
            .and_then(|i| i.current_revision.as_deref())
            .or(self.npm["version"].as_str())
            .or(self.commit.as_deref())
            .or(self.metadata.version.as_deref())
            .or_else(|| local?.manifest.version.as_deref())
    }
}

impl Gallery {
    pub fn update_failed(&mut self, name: &str, reason: &str) {
        let errors = self.error.get_or_insert_default();
        if !errors.is_empty() {
            errors.push('\n');
        }
        errors.push_str(&format!("Could not update {name}. {reason}"));
    }

    pub fn busy(&self) -> bool {
        self.loading || self.installing.is_some() || self.checking || !self.updates.is_empty()
    }

    pub fn proposal(&self, plugin: &PluginListItem) -> Option<&Value> {
        let id = plugin.id.as_str();
        let item = self.previews.get(id)?;
        let proposal = &item["proposal"];
        let expected = proposal["expected"]["revision"].as_str()?;
        let target = &proposal["target"];
        (item["outcome"] == "update"
            && item["id"] == id
            && proposal["id"] == id
            && target == &item["target"]
            && target["version"].as_str().or(target["commit"].as_str()).is_some()
            && plugin.revision(self.files.entries.get(id)).is_none_or(|current| current == expected))
        .then_some(proposal)
    }

    pub fn poll(&mut self, ctx: &Context) -> bool {
        let changed = self.files.poll();
        if changed {
            self.revision = Revision::default();
        }
        self.pictures.poll(ctx) || changed
    }
}

#[derive(Default)]
pub struct Files {
    pub entries: HashMap<String, Local>,
    pending: Option<Receiver<HashMap<String, Local>>>,
}

impl Files {
    pub fn scan(&mut self, ctx: &Context, plugins: &[PluginListItem], local: bool) {
        *self = Self::default();
        if !local || plugins.is_empty() {
            return;
        }
        let paths: Vec<_> = plugins
            .iter()
            .filter(|plugin| Path::new(&plugin.path).is_absolute())
            .map(|plugin| (plugin.id.clone(), PathBuf::from(&plugin.path)))
            .collect();
        if paths.is_empty() {
            return;
        }
        let ctx = ctx.clone();
        let (tx, rx) = bounded(1);
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let mut entries = HashMap::new();
            let mut sources = HashMap::new();
            for (id, path) in paths {
                let root = path.ancestors().find(|dir| {
                    dir.file_name().is_some_and(|n| n == "plugins")
                        && path
                            .strip_prefix(dir)
                            .ok()
                            .and_then(|p| p.iter().next())
                            .is_some_and(|n| n == id.as_str())
                });
                let source = root.and_then(|dir| {
                    let records = sources
                        .entry(dir.to_owned())
                        .or_insert_with(|| json(&dir.join("sources.json")));
                    serde_json::from_value(records[&id].clone()).ok()
                });
                entries.insert(id.clone(), Local::read(&id, &path, source));
            }
            if tx.send(entries).is_ok() {
                crate::pane::wake_for_events(&ctx);
            }
        });
    }

    fn poll(&mut self) -> bool {
        let Some(rx) = &self.pending else { return false };
        match rx.try_recv() {
            Ok(entries) => self.entries = entries,
            Err(crossbeam_channel::TryRecvError::Empty) => return false,
            Err(_) => (),
        }
        self.pending = None;
        true
    }
}

fn read(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn json(path: &Path) -> Value {
    read(path, 1024 * 1024)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[derive(Default)]
pub struct Local {
    pub code: bool,
    pub bundled: bool,
    pub source: Option<SourceIdentity>,
    pub manifest: Metadata,
    pub images: Vec<Picture>,
}

impl Local {
    pub fn read(id: &str, path: &Path, source: Option<SourceIdentity>) -> Self {
        let mut manifest: Metadata =
            serde_json::from_value(json(&path.join("paseo-plugin.json"))).unwrap_or_default();
        if manifest.version.is_none() {
            manifest.version = json(&path.join("package.json"))["version"].as_str().map(str::to_owned);
        }
        let mut images = Vec::new();
        manifest.add_images(&mut images, Some(path));
        if let Some(bytes) = read(&path.join("OVERVIEW.md"), 512 * 1024) {
            let markdown = String::from_utf8_lossy(&bytes);
            for event in pulldown_cmark::Parser::new(&markdown) {
                if let pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { dest_url, .. }) = event {
                    add_image(&mut images, &dest_url, Some(path));
                }
            }
        }
        for dir in ["screenshots", "docs/screenshots", "docs"] {
            let directory = path.join(dir);
            if directory.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                let mut files: Vec<_> = std::fs::read_dir(directory)
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .take(128)
                    .map(|entry| entry.file_name())
                    .collect();
                files.sort();
                for file in files {
                    add_image(&mut images, &format!("{dir}/{}", file.to_string_lossy()), Some(path));
                }
            }
        }
        Self {
            bundled: json(&path.join(".hexu-bundled"))["id"] == id,
            code: crate::plugin_aot::find_client_entry(path).is_some(),
            source,
            manifest,
            images,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Picture {
    File(PathBuf, PathBuf),
    Url(String),
}

impl Metadata {
    pub fn add_images(&self, images: &mut Vec<Picture>, root: Option<&Path>) {
        for src in &self.media {
            add_image(images, src, root);
        }
        for item in self.screenshots.as_array().into_iter().flatten() {
            if let Some(src) = item
                .as_str()
                .or_else(|| item["url"].as_str())
                .or_else(|| item["path"].as_str())
            {
                add_image(images, src, root);
            }
        }
    }
}

fn add_image(images: &mut Vec<Picture>, src: &str, root: Option<&Path>) {
    if images.len() >= 16 {
        return;
    }
    let path = src.split(['?', '#']).next().unwrap_or_default();
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    let image = if src.starts_with("https://") {
        if matches!(ext.as_str(), "mp4" | "webm" | "mov") {
            return;
        }
        Picture::Url(src.to_owned())
    } else {
        let Some(root) = root else { return };
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
            || !Path::new(path)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir))
        {
            return;
        }
        Picture::File(root.to_owned(), PathBuf::from(path))
    };
    if !images.contains(&image) {
        images.push(image);
    }
}

impl Picture {
    fn decode(&self) -> Option<ColorImage> {
        const LIMIT: u64 = 12 * 1024 * 1024;
        let bytes = match self {
            Self::File(root, relative) => {
                let root = root.canonicalize().ok()?;
                let file = root.join(relative).canonicalize().ok()?;
                if !file.starts_with(root) {
                    return None;
                }
                read(&file, LIMIT)?
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Url(url) => {
                let agent = ureq::Agent::new_with_config(
                    ureq::Agent::config_builder()
                        .https_only(true)
                        .max_redirects(0)
                        .timeout_global(Some(Duration::from_secs(10)))
                        .build(),
                );
                agent
                    .get(url)
                    .call()
                    .ok()?
                    .body_mut()
                    .with_config()
                    .limit(LIMIT)
                    .read_to_vec()
                    .ok()?
            }
            #[cfg(target_arch = "wasm32")]
            Self::Url(_) => return None,
        };
        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        let image = if image.width() > 1600 || image.height() > 1000 {
            image.thumbnail(1600, 1000)
        } else {
            image
        }
        .into_rgba8();
        Some(ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            &image,
        ))
    }
}

type Key = (Revision, Picture);
const CAPACITY: usize = 6;

#[derive(Default)]
pub struct Pictures(Mutex<Cache>);

#[derive(Default)]
struct Cache {
    ready: VecDeque<(Key, Option<TextureHandle>)>,
    pending: Vec<(Key, Receiver<Option<ColorImage>>)>,
}

impl Pictures {
    pub fn texture(&self, ctx: &Context, revision: Revision, picture: &Picture) -> Option<TextureHandle> {
        let key = (revision, picture.clone());
        let mut cache = self.0.lock().unwrap();
        if let Some(at) = cache.ready.iter().position(|(k, _)| k == &key) {
            let hit = cache.ready.remove(at).unwrap();
            let texture = hit.1.clone();
            cache.ready.push_back(hit);
            return texture;
        }
        if cache.pending.len() < 2 && !cache.pending.iter().any(|(k, _)| k == &key) {
            let (tx, rx) = bounded(1);
            cache.pending.push((key, rx));
            let picture = picture.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(picture.decode());
                crate::pane::wake_for_events(&ctx);
            });
        }
        None
    }

    fn poll(&mut self, ctx: &Context) -> bool {
        let Cache { ready, pending } = self.0.get_mut().unwrap();
        let before = pending.len();
        pending.retain(|(key, rx)| {
            let image = match rx.try_recv() {
                Ok(image) => image,
                Err(crossbeam_channel::TryRecvError::Empty) => return true,
                Err(_) => None,
            };
            let texture = image.map(|image| ctx.load_texture("plugin preview", image, TextureOptions::LINEAR));
            ready.push_back((key.clone(), texture));
            if ready.len() > CAPACITY {
                ready.pop_front();
            }
            false
        });
        before != pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_is_read_from_the_plugin_root_and_sources_file() {
        let temp = std::env::temp_dir().join(format!("hexu-plugin-preview-{}", std::process::id()));
        let root = temp.join("plugins/demo/checkout");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::create_dir_all(root.join("screenshots")).unwrap();
        std::fs::write(
            temp.join("plugins/sources.json"),
            r#"{"demo":{"remote":"git@host:org/demo.git"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("paseo-plugin.json"),
            r#"{"version":"2.0.0","media":["cover.png","../escape.png"]}"#,
        )
        .unwrap();
        std::fs::write(root.join("OVERVIEW.md"), "![Details](docs/detail.png)").unwrap();
        std::fs::write(root.join("index.client.tsx"), "").unwrap();
        let image = image::RgbaImage::new(2000, 100);
        for path in ["cover.png", "docs/detail.png", "screenshots/list.png"] {
            image.save(root.join(path)).unwrap();
        }
        let mut files = Files::default();
        let plugin = PluginListItem {
            id: "demo".into(),
            path: root.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let ctx = Context::default();
        files.scan(&ctx, std::slice::from_ref(&plugin), false);
        assert!(files.pending.is_none());
        files.scan(&ctx, &[plugin], true);
        let entries = files.pending.take().unwrap().recv().unwrap();
        let local = &entries["demo"];
        assert_eq!(
            local.source.as_ref().unwrap().remote.as_deref(),
            Some("git@host:org/demo.git")
        );
        assert!(local.code);
        assert_eq!(local.manifest.version.as_deref(), Some("2.0.0"));
        assert_eq!(local.images.len(), 3);
        assert_eq!(local.images[0].decode().unwrap().resolution(), [1600, 80]);
        assert!(Picture::File(root.clone(), "../escape.png".into()).decode().is_none());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn metadata_rejects_paths_outside_plugin_and_skips_video() {
        let data: Metadata = serde_json::from_value(serde_json::json!({
            "media":["https://cdn.example/demo.webm","../private.png","/outside.png","screenshots/01.jpg"],
            "screenshots":[{"url":"https://cdn.example/show.png"},{"path":"screenshots/02.jpg"}]
        }))
        .unwrap();
        let mut pictures = Vec::new();
        data.add_images(&mut pictures, None);
        assert_eq!(pictures, [Picture::Url("https://cdn.example/show.png".into())]);
        data.add_images(&mut pictures, Some(Path::new("demo")));
        assert_eq!(pictures.len(), 3);
        for i in 0..40 {
            add_image(&mut pictures, &format!("https://cdn.example/{i}.jpg"), None);
        }
        assert_eq!(pictures.len(), 16);
    }

    #[test]
    fn texture_cache_hits_and_evicts_old_revisions() {
        let ctx = Context::default();
        let mut pictures = Pictures::default();
        let pic = Picture::File(PathBuf::new(), PathBuf::new());
        let mut keys = Vec::new();
        for _ in 0..CAPACITY + 1 {
            let key = (Revision::default(), pic.clone());
            keys.push(key.clone());
            let (tx, rx) = bounded(1);
            tx.send(Some(ColorImage::filled([2, 2], egui::Color32::default())))
                .unwrap();
            pictures.0.get_mut().unwrap().pending.push((key, rx));
            assert!(pictures.poll(&ctx));
        }
        let cache = pictures.0.get_mut().unwrap();
        assert_eq!(cache.ready.len(), CAPACITY);
        assert!(!cache.ready.iter().any(|(key, _)| key == &keys[0]));
        let first = pictures.texture(&ctx, keys[1].0, &pic).unwrap();
        assert_eq!(pictures.texture(&ctx, keys[1].0, &pic).unwrap().id(), first.id());
        assert!(pictures.0.get_mut().unwrap().pending.is_empty());
    }
}
