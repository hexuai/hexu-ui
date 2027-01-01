//! One GPU sprite atlas for all embedded UI and file-type SVG icons.
//!
//! With every rasterized icon in one `egui::TextureHandle`, icons need no `TextureId` switches of
//! their own, which would split tessellation and add GPU draw calls.

use crate::icons::{BrandIcon, FileIcon, Icon, Under, darken_pale};
use crate::ui::widgets::FxBuildHasher;
use egui::{ColorImage, Pos2, Rect, TextureHandle, TextureId, TextureOptions};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static PRELOADED_ICONS: OnceLock<Mutex<HashMap<(u16, u16), ColorImage, FxBuildHasher>>> =
    OnceLock::new();

fn preloaded_store() -> &'static Mutex<HashMap<(u16, u16), ColorImage, FxBuildHasher>> {
    PRELOADED_ICONS.get_or_init(|| Mutex::new(HashMap::with_capacity_and_hasher(64, FxBuildHasher)))
}

/// Returns the expected scale factor first, followed by any distinct common desktop scales so
/// stale saved scale factors still hit pre-rasterized icons on frame 0.
fn startup_scales(expected_ppp: f32) -> Vec<f32> {
    let expected = expected_ppp.clamp(0.2, 16.0);
    let mut scales = Vec::with_capacity(5);
    scales.push(expected);
    for candidate in [1.0f32, 2.0, 1.25, 1.5] {
        if !scales.iter().any(|s| (s - candidate).abs() < 0.01) {
            scales.push(candidate);
        }
    }
    scales
}

/// Pre-rasterizes the shell's initial SVG icons on a background startup thread so frame 0 can
/// pack them straight into the GPU atlas without invoking `resvg` on the UI thread.
///
/// Rasterizes `pixels_per_point` first and flushes each scale incrementally so matched startups
/// hit immediately while stale saved scales still fall back to common desktop scales.
pub fn preload_startup_icons(ui_font_size: f32, pixels_per_point: f32) {
    crate::theme::set_ui_font_size(ui_font_size);
    const SHELL_16: &[Icon] = &[
        Icon::PanelLeft,
        Icon::SquarePen,
        Icon::Search,
        Icon::PanelRight,
        Icon::Maximize2,
        Icon::Plus,
        Icon::ListFilter,
        Icon::FolderPlus,
    ];
    const SHELL_14: &[Icon] = &[
        Icon::Settings,
        Icon::Palette,
        Icon::RefreshCw,
        Icon::CircleArrowUp,
        Icon::Zap,
        Icon::Disc3,
        Icon::Leaf,
        Icon::CircleQuestionMark,
        Icon::Bell,
        Icon::BellOff,
        Icon::ClipboardPaste,
        Icon::Plus,
        Icon::ListFilter,
        Icon::FolderPlus,
        Icon::ChevronDown,
        Icon::ChevronRight,
        Icon::ChevronLeft,
        Icon::Bot,
        Icon::Search,
        Icon::Eye,
        Icon::Wrench,
        Icon::Sparkles,
    ];
    const SHELL_12: &[Icon] = &[Icon::X, Icon::ChevronRight, Icon::ChevronDown, Icon::Bot, Icon::Pin];

    let s16 = crate::theme::icon_px(16.0);
    let s14 = crate::theme::icon_px(14.0);
    let s12 = crate::theme::icon_px(12.0);
    let opts = resvg::usvg::Options::default();

    let mut batch: Vec<((u16, u16), ColorImage)> = Vec::with_capacity(36);
    for ppp in startup_scales(pixels_per_point) {
        for &(icons, size) in &[(SHELL_16, s16), (SHELL_14, s14), (SHELL_12, s12)] {
            let px = (size * ppp).round().clamp(1.0, 256.0) as u16;
            let hint = egui::SizeHint::Size {
                width: u32::from(px),
                height: u32::from(px),
                maintain_aspect_ratio: true,
            };
            for &icon in icons {
                if let Ok(img) =
                    egui_extras::image::load_svg_bytes_with_size(icon.bytes(), hint, &opts)
                {
                    batch.push(((icon as u16, px), img));
                }
            }
        }
        // Flush each scale incrementally so frame 0 hits as soon as the expected scale finishes.
        if let Ok(mut store) = preloaded_store().lock() {
            for (k, img) in batch.drain(..) {
                store.entry(k).or_insert(img);
            }
        }
    }
}

/// Releases any unused pre-rasterized startup icon images after frame 0 has drawn.
pub fn clear_preloaded_icons() {
    if let Some(lock) = PRELOADED_ICONS.get()
        && let Ok(mut store) = lock.lock()
    {
        store.clear();
        store.shrink_to_fit();
    }
}

const DEFAULT_ATLAS_DIM: usize = 256;
const MAX_ATLAS_DIM: usize = 1024;
const PAD: usize = 2;

static NEXT_CTX_UID: AtomicU64 = AtomicU64::new(1);

/// The set that an icon's number belongs to, and the colors it is drawn in.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Ui,
    Win2k,
    File(Under),
    Brand { dark: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct AtlasKey {
    ctx_uid: u64,
    kind: Kind,
    discriminant: u16,
    px: u16,
}

#[derive(Clone, Copy)]
pub struct AtlasEntry {
    pub tex_id: TextureId,
    pub uv: Rect,
}

struct AtlasPage {
    handle: TextureHandle,
    tex_id: TextureId,
    dim: usize,
    cursor_x: usize,
    cursor_y: usize,
    row_h: usize,
}

impl AtlasPage {
    fn new(ctx: &egui::Context, page_idx: usize, dim: usize) -> Self {
        let blank = ColorImage::new(
            [dim, dim],
            vec![egui::Color32::TRANSPARENT; dim * dim],
        );
        let handle = ctx.load_texture(
            format!("hexu_ui_icon_atlas_{page_idx}"),
            blank,
            TextureOptions::LINEAR,
        );
        let tex_id = handle.id();
        Self {
            handle,
            tex_id,
            dim,
            cursor_x: PAD,
            cursor_y: PAD,
            row_h: 0,
        }
    }

    fn can_fit(&self, w: usize, h: usize) -> bool {
        if w == 0 || h == 0 || w + PAD * 2 > self.dim || h + PAD * 2 > self.dim {
            return false;
        }
        if self.cursor_x + w + PAD <= self.dim {
            self.cursor_y + h + PAD <= self.dim
        } else {
            self.cursor_y + self.row_h + PAD + h + PAD <= self.dim
        }
    }

    fn try_insert(&mut self, img: ColorImage) -> Option<AtlasEntry> {
        let [w, h] = img.resolution();
        if !self.can_fit(w, h) {
            return None;
        }
        if self.cursor_x + w + PAD > self.dim {
            self.cursor_x = PAD;
            self.cursor_y += self.row_h + PAD;
            self.row_h = 0;
        }
        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x += w + PAD;
        self.row_h = self.row_h.max(h);

        self.handle.set_partial([x, y], img, TextureOptions::LINEAR);
        let inv = 1.0 / self.dim as f32;
        let uv = Rect::from_min_max(
            Pos2::new(x as f32 * inv, y as f32 * inv),
            Pos2::new((x + w) as f32 * inv, (y + h) as f32 * inv),
        );
        Some(AtlasEntry {
            tex_id: self.tex_id,
            uv,
        })
    }
}

struct AtlasStore {
    pages_by_ctx: HashMap<u64, Vec<AtlasPage>, FxBuildHasher>,
    entries: HashMap<AtlasKey, AtlasEntry, FxBuildHasher>,
}

impl Default for AtlasStore {
    fn default() -> Self {
        Self {
            pages_by_ctx: HashMap::with_capacity_and_hasher(4, FxBuildHasher),
            entries: HashMap::with_capacity_and_hasher(256, FxBuildHasher),
        }
    }
}

thread_local! {
    static ATLAS: RefCell<AtlasStore> = RefCell::new(AtlasStore::default());
    static ICON_USVG_OPTS: resvg::usvg::Options<'static> = resvg::usvg::Options::default();
}

/// Returns a stable per-`egui::Context` identifier stored in context temp data.
pub fn ctx_uid(ctx: &egui::Context) -> u64 {
    let id = egui::Id::unique("hexu_ui_icon_atlas_ctx_uid");
    ctx.data_mut(|d| {
        *d.get_temp_mut_or_insert_with(id, || NEXT_CTX_UID.fetch_add(1, Ordering::Relaxed))
    })
}

fn rasterize_svg(svg_bytes: &[u8], px: u32) -> Option<ColorImage> {
    let t0 = crate::startup_perf::is_enabled().then(crate::time::Instant::now);
    let hint = egui::SizeHint::Size {
        width: px,
        height: px,
        maintain_aspect_ratio: true,
    };
    let out = ICON_USVG_OPTS.with(|opts| {
        egui_extras::image::load_svg_bytes_with_size(svg_bytes, hint, opts).ok()
    });
    if let Some(t0) = t0 {
        crate::startup_perf::add_icon_raster(t0.elapsed().as_nanos() as u64);
    }
    out
}

fn lookup_or_pack(
    ctx: &egui::Context,
    ctx_id: u64,
    kind: Kind,
    discriminant: u16,
    px: u16,
    rasterize: impl FnOnce(u32) -> Option<ColorImage>,
) -> Option<AtlasEntry> {
    let key = AtlasKey {
        ctx_uid: ctx_id,
        kind,
        discriminant,
        px,
    };
    if let Some(entry) = ATLAS.with(|a| a.borrow().entries.get(&key).copied()) {
        return Some(entry);
    }
    let preloaded = if kind == Kind::Ui {
        PRELOADED_ICONS
            .get()
            .and_then(|lock| lock.try_lock().ok())
            .and_then(|mut store| store.remove(&(discriminant, px)))
    } else {
        None
    };
    let img = preloaded.or_else(|| rasterize(u32::from(px.max(1))))?;
    let [w, h] = img.resolution();
    ATLAS.with(|a| {
        let mut store = a.borrow_mut();
        // Bound memory if many test contexts are created in one process.
        if store.pages_by_ctx.len() > 16 {
            store.pages_by_ctx.clear();
            store.entries.clear();
        }
        let pages = store.pages_by_ctx.entry(ctx_id).or_default();
        let entry = if let Some(last) = pages.last_mut()
            && last.can_fit(w, h)
        {
            last.try_insert(img)?
        } else {
            let needed = w.max(h).saturating_add(PAD * 2);
            let dim = needed
                .next_power_of_two()
                .clamp(DEFAULT_ATLAS_DIM, MAX_ATLAS_DIM);
            let mut page = AtlasPage::new(ctx, pages.len(), dim);
            let e = page.try_insert(img)?;
            pages.push(page);
            e
        };
        store.entries.insert(key, entry);
        Some(entry)
    })
}

#[inline]
pub fn icon_entry(ctx: &egui::Context, ctx_id: u64, icon: Icon, size: f32, ppp: f32) -> Option<AtlasEntry> {
    let px = (size * ppp).round().clamp(1.0, 256.0) as u16;
    lookup_or_pack(ctx, ctx_id, Kind::Ui, icon as u16, px, |p| {
        rasterize_svg(icon.bytes(), p)
    })
}

#[inline]
pub fn win2k_icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: crate::win2k::Win2kIcon,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = (size * ppp).round().clamp(1.0, 256.0) as u16;
    lookup_or_pack(ctx, ctx_id, Kind::Win2k, icon as u16, px, |p| rasterize_svg(&icon.svg(p), p))
}

#[inline]
pub fn file_icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: FileIcon,
    under: Under,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = (size * ppp).round().clamp(1.0, 256.0) as u16;
    lookup_or_pack(ctx, ctx_id, Kind::File(under), icon as u16, px, |p| {
        rasterize_svg(icon.svg_on(under).as_bytes(), p)
    })
}

#[inline]
pub fn brand_icon_entry(
    ctx: &egui::Context,
    ctx_id: u64,
    icon: BrandIcon,
    dark: bool,
    size: f32,
    ppp: f32,
) -> Option<AtlasEntry> {
    let px = (size * ppp).round().clamp(1.0, 256.0) as u16;
    lookup_or_pack(ctx, ctx_id, Kind::Brand { dark }, icon as u16, px, |p| {
        if dark {
            rasterize_svg(icon.bytes(), p)
        } else {
            let svg = std::str::from_utf8(icon.bytes()).unwrap_or_default();
            rasterize_svg(darken_pale(svg).as_bytes(), p)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win2k::Win2kIcon;

    /// Each set counts its icons from zero, and a change of theme keeps the atlas.
    #[test]
    fn icons_of_different_sets_never_share_an_entry() {
        let ctx = egui::Context::default();
        let id = ctx_uid(&ctx);
        let brand = BrandIcon::OpenAi;
        let classic = *Win2kIcon::ALL.iter().find(|icon| **icon as u16 == brand as u16).expect("as many icons");
        let file = *FileIcon::ALL.iter().find(|icon| **icon as u16 == brand as u16).expect("as many icons");
        let ui = *Icon::ALL.iter().find(|icon| **icon as u16 == brand as u16).expect("as many icons");
        let entries = [
            icon_entry(&ctx, id, ui, 16.0, 1.0),
            win2k_icon_entry(&ctx, id, classic, 16.0, 1.0),
            file_icon_entry(&ctx, id, file, Under::Light, 16.0, 1.0),
            file_icon_entry(&ctx, id, file, Under::Dark, 16.0, 1.0),
            file_icon_entry(&ctx, id, file, Under::Glass, 16.0, 1.0),
            brand_icon_entry(&ctx, id, brand, false, 16.0, 1.0),
            brand_icon_entry(&ctx, id, brand, true, 16.0, 1.0),
        ]
        .map(|entry| entry.expect("a drawing"));
        for (i, a) in entries.iter().enumerate() {
            assert!(entries[i + 1..].iter().all(|b| (a.tex_id, a.uv) != (b.tex_id, b.uv)), "entry {i}");
        }
        let again = win2k_icon_entry(&ctx, id, classic, 16.0, 1.0).expect("a drawing");
        assert_eq!((again.tex_id, again.uv), (entries[1].tex_id, entries[1].uv), "packed once");
    }

    #[test]
    fn startup_scales_prioritizes_expected_and_keeps_distinct_desktop_fallbacks() {
        assert_eq!(startup_scales(1.0), vec![1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(1.5), vec![1.5, 1.0, 2.0, 1.25]);
        assert_eq!(startup_scales(1.75), vec![1.75, 1.0, 2.0, 1.25, 1.5]);
        assert_eq!(startup_scales(0.05), vec![0.2, 1.0, 2.0, 1.25, 1.5]);
    }
}
