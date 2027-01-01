use super::{
    InlineRasterJob, InlineRasterLoader, is_animated_raster, is_inline_raster_candidate,
    worker_file_path,
};
use egui::{Context, Id, Response, TextureHandle, Vec2};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DELAY: f64 = 0.050;
const CAPACITY: usize = 3;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;

struct Source {
    uri: String,
    bytes: Option<Arc<[u8]>>,
}

impl Source {
    fn matches(&self, uri: &str, bytes: Option<&Arc<[u8]>>) -> bool {
        self.uri == uri
            && match (&self.bytes, bytes) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Default)]
struct Cache {
    // A missing handle records a rejected prefetch or a texture owned by the normal loader.
    entries: VecDeque<(Source, Option<TextureHandle>)>,
    pending: Option<Source>,
    #[cfg(test)]
    submitted: usize,
}

impl Cache {
    fn lookup(&mut self, uri: &str, bytes: Option<&Arc<[u8]>>) -> Option<Option<TextureHandle>> {
        let index = self
            .entries
            .iter()
            .position(|(source, _)| source.matches(uri, bytes))?;
        let entry = self.entries.remove(index).unwrap();
        let texture = entry.1.clone();
        self.entries.push_back(entry);
        Some(texture)
    }

    fn insert(&mut self, source: Source, texture: Option<TextureHandle>) {
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((source, texture));
    }
}

fn cache(ctx: &Context) -> Arc<Mutex<Cache>> {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Arc<Mutex<Cache>>>(Id::unique("lightbox_prefetch_cache"))
            .clone()
    })
}

pub(super) struct Job {
    cache: Arc<Mutex<Cache>>,
    uri: String,
    bytes: Option<Arc<[u8]>>,
    ctx: Context,
    max_side: u32,
}

fn fits(width: u32, height: u32, max_side: u32) -> bool {
    width > 0
        && height > 0
        && width <= max_side
        && height <= max_side
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

fn decode(uri: &str, bytes: Option<&[u8]>, max_side: u32) -> Option<egui::ColorImage> {
    use image::ImageDecoder as _;

    let mut file_bytes = Vec::new();
    let raw = match bytes {
        Some(bytes) => bytes,
        None => {
            let path = worker_file_path(uri).ok()?;
            std::fs::File::open(path)
                .ok()?
                .take(MAX_SOURCE_BYTES as u64 + 1)
                .read_to_end(&mut file_bytes)
                .ok()?;
            &file_bytes
        }
    };
    if raw.len() > MAX_SOURCE_BYTES {
        return None;
    }

    let mut reader = image::ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !fits(width, height, max_side) || is_animated_raster(format, raw) {
        return None;
    }
    let rgba = image::DynamicImage::from_decoder(decoder)
        .ok()?
        .into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}

pub(super) fn run(job: Job) {
    let texture = decode(&job.uri, job.bytes.as_deref(), job.max_side).map(|image| {
        job.ctx.load_texture(
            format!("hexu-ui-lightbox:{}", job.uri),
            image,
            egui::TextureOptions::LINEAR,
        )
    });
    let mut cache = job.cache.lock().unwrap_or_else(|e| e.into_inner());
    let source = cache.pending.take().expect("one lightbox job in flight");
    cache.insert(source, texture);
    drop(cache);
    use crate::pane::Pane;
    crate::pane::wake_panes(&job.ctx, &[Pane::Conversation, Pane::Explorer]);
}

#[derive(Clone)]
struct Hover {
    widget: Id,
    source: Arc<Source>,
    ready_at: f64,
    handled: bool,
}

fn hover_id() -> Id {
    Id::unique("lightbox_prefetch_hover")
}

pub(super) fn prune_hover(ctx: &Context, lightbox_open: bool) {
    let id = hover_id();
    if let Some(hover) = ctx.data(|data| data.get_temp::<Hover>(id))
        && (lightbox_open
            || ctx
                .read_response(hover.widget)
                .is_none_or(|resp| !ctx.rect_contains_pointer(resp.layer_id, resp.interact_rect)))
    {
        ctx.data_mut(|data| data.remove::<Hover>(id));
    }
}

pub(super) fn observe(
    resp: &Response,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
    natural: Vec2,
    preview: egui::load::SizedTexture,
) {
    let ctx = &resp.ctx;
    let id = hover_id();
    let (now, max_side) = ctx.input(|i| (i.time, i.max_texture_side as u32));
    if !is_inline_raster_candidate(uri, bytes)
        || !fits(natural.x as u32, natural.y as u32, max_side)
        || bytes.is_some_and(|bytes| bytes.len() > MAX_SOURCE_BYTES)
        || super::is_lightbox_open(ctx)
    {
        return;
    }
    let wait = ctx.data_mut(|data| {
        let hover = data.get_temp_mut_or_insert_with(id, || Hover {
            widget: resp.id,
            source: Arc::new(Source {
                uri: uri.into(),
                bytes: bytes.cloned(),
            }),
            ready_at: now + DELAY,
            handled: false,
        });
        if hover.widget != resp.id || !hover.source.matches(uri, bytes) {
            *hover = Hover {
                widget: resp.id,
                source: Arc::new(Source {
                    uri: uri.into(),
                    bytes: bytes.cloned(),
                }),
                ready_at: now + DELAY,
                handled: false,
            };
        }
        (!hover.handled).then_some(hover.ready_at - now)
    });
    let Some(wait) = wait else { return };
    if wait > 0.0 {
        let wait = Duration::from_secs_f64(wait);
        crate::pane::changes_in_duration(wait);
        ctx.request_repaint_after(wait);
        return;
    }

    if queue(ctx, uri, bytes, natural, preview, max_side) {
        ctx.data_mut(|data| {
            data.get_temp_mut_or_insert_with::<Hover>(id, || unreachable!())
                .handled = true;
        });
    }
}

fn queue(
    ctx: &Context,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
    natural: Vec2,
    preview: egui::load::SizedTexture,
    max_side: u32,
) -> bool {
    let loader = InlineRasterLoader::global();
    let cache = cache(ctx);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.lookup(uri, bytes).is_some() {
        return true;
    }
    let source = Source {
        uri: uri.into(),
        bytes: bytes.cloned(),
    };
    if preview.size == natural
        && let Some(handle) = super::inline_preview_handle(ctx, preview.id)
    {
        guard.insert(source, Some(handle));
        return true;
    }
    if let Some(pending) = &guard.pending {
        return pending.matches(uri, bytes);
    }
    let job = Job {
        cache: Arc::clone(&cache),
        uri: uri.into(),
        bytes: bytes.cloned(),
        ctx: ctx.clone(),
        max_side,
    };
    if let Some(worker) = loader.worker()
        && worker.try_send(InlineRasterJob::Lightbox(job)).is_ok()
    {
        guard.pending = Some(source);
        #[cfg(test)]
        {
            guard.submitted += 1;
        }
        return true;
    }
    false
}

pub(super) fn insert_loaded(
    ctx: &Context,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
    handle: TextureHandle,
) {
    let cache = cache(ctx);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.entries.retain(|(source, _)| !source.matches(uri, bytes));
    cache.insert(
        Source {
            uri: uri.into(),
            bytes: bytes.cloned(),
        },
        Some(handle),
    );
}

pub(super) fn remember_loaded(ctx: &Context, uri: &str, bytes: Option<&Arc<[u8]>>, size: Vec2) {
    let max_side = ctx.input(|i| i.max_texture_side as u32);
    if !is_inline_raster_candidate(uri, bytes)
        || !fits(size.x as u32, size.y as u32, max_side)
        || bytes.is_some_and(|bytes| bytes.len() > MAX_SOURCE_BYTES)
    {
        return;
    }
    let cache = cache(ctx);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.lookup(uri, bytes).is_none() {
        cache.insert(
            Source {
                uri: uri.into(),
                bytes: bytes.cloned(),
            },
            None,
        );
    }
}

pub(super) fn load(
    ctx: &Context,
    uri: &str,
    bytes: Option<&Arc<[u8]>>,
) -> Option<egui::load::TexturePoll> {
    let cache =
        ctx.data(|data| data.get_temp::<Arc<Mutex<Cache>>>(Id::unique("lightbox_prefetch_cache")))?;
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(Some(handle)) = cache.lookup(uri, bytes) {
        return Some(egui::load::TexturePoll::Ready {
            texture: egui::load::SizedTexture::from_handle(&handle),
        });
    }
    cache
        .pending
        .as_ref()
        .filter(|source| source.matches(uri, bytes))
        .map(|_| egui::load::TexturePoll::Pending { size: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::load::{SizedTexture, TexturePoll};
    use egui::{
        Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, TextureId, pos2, vec2,
    };

    fn png() -> Arc<[u8]> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(640, 160, image::Rgba([40, 120, 220, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes.into()
    }

    fn submitted(ctx: &Context) -> usize {
        cache(ctx).lock().unwrap().submitted
    }

    fn ready(ctx: &Context, uri: &str, bytes: Option<&Arc<[u8]>>) -> SizedTexture {
        match load(ctx, uri, bytes) {
            Some(TexturePoll::Ready { texture }) => texture,
            _ => panic!("expected a native-size cached texture for {uri}"),
        }
    }

    fn uses_texture(shape: &Shape, id: TextureId) -> bool {
        match shape {
            Shape::Mesh(mesh) => mesh.texture_id == id,
            Shape::Rect(rect) => rect
                .brush
                .as_ref()
                .is_some_and(|brush| brush.fill_texture_id == id),
            Shape::Vec(shapes) => shapes.iter().any(|shape| uses_texture(shape, id)),
            _ => false,
        }
    }

    #[test]
    fn hovering_inline_image_predecodes_and_click_paints_full_resolution_in_first_frame() {
        let ctx = Context::default();
        let bytes = png();
        let uri = "bytes://lightbox-prefetch-inline.png";
        let palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::PureBlack);
        let pointer = pos2(70.0, 32.0);
        let frame = |time, events| {
            let mut out = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    super::super::show_image(
                        ui,
                        &palette,
                        uri.into(),
                        Some(&bytes),
                        "PNG",
                        vec2(200.0, 140.0),
                        vec2(200.0, 140.0),
                    );
                    super::super::show_lightbox_if_open(ui.ctx(), &palette);
                },
            );
            out.textures_delta.clear();
            out
        };
        frame(0.5, vec![]);
        super::super::wait_for_tab_image_worker();
        frame(0.6, vec![]);
        frame(1.0, vec![Event::PointerMoved(pointer)]);
        frame(1.049, vec![]);
        assert_eq!(submitted(&ctx), 0);
        frame(1.051, vec![]);
        super::super::wait_for_tab_image_worker();
        assert_eq!(submitted(&ctx), 1);
        let texture = ready(&ctx, uri, Some(&bytes));
        assert_eq!(texture.size, vec2(640.0, 160.0));

        frame(1.2, vec![]);
        frame(1.3, vec![Event::PointerMoved(pos2(800.0, 520.0))]);
        frame(1.4, vec![Event::PointerMoved(pointer)]);
        frame(1.46, vec![]);
        assert_eq!(submitted(&ctx), 1);

        let button = |pressed| Event::PointerButton {
            pos: pointer,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(1.47, vec![button(true)]);
        let first = frame(1.48, vec![button(false)]);
        assert!(super::super::is_lightbox_open(&ctx));
        assert!(
            first
                .shapes
                .iter()
                .any(|shape| uses_texture(&shape.shape, texture.id))
        );
        assert_eq!(submitted(&ctx), 1);
    }

    #[test]
    fn board_and_user_attachment_thumbnails_prefetch_native_size() {
        let bytes = png();
        let path =
            std::env::temp_dir().join(format!("hexu-ui-lightbox-board-{}.png", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let board_uri = format!("file://{}", path.display());
        let attachment_uri = "bytes://lightbox-prefetch-attachment.png";
        let images = [crate::state::UserImage {
            id: attachment_uri.into(),
            uri: attachment_uri.into(),
            file_name: "attachment.png".into(),
            mime_type: "image/png".into(),
            bytes: Some(Arc::clone(&bytes)),
            width: 640,
            height: 160,
            size: bytes.len() as u64,
            path: String::new(),
        }];
        let palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::PureBlack);
        for (uri, source) in [(board_uri.as_str(), None), (attachment_uri, Some(&bytes))] {
            let ctx = Context::default();
            let frame = |time, events| {
                let mut out = ctx.run_ui(
                    RawInput {
                        time: Some(time),
                        events,
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
                        ..Default::default()
                    },
                    |ui| {
                        if source.is_none() {
                            super::super::show_board_thumbnail(
                                ui,
                                &palette,
                                &path,
                                "board image",
                                vec2(240.0, 120.0),
                            );
                        } else {
                            super::super::show_user_images(
                                ui,
                                &palette,
                                &images,
                                &Default::default(),
                                240.0,
                            );
                        }
                        super::super::show_lightbox_if_open(ui.ctx(), &palette);
                    },
                );
                out.textures_delta.clear();
                out
            };

            frame(1.0, vec![]);
            super::super::wait_for_tab_image_worker();
            frame(1.01, vec![]);
            let pointer = pos2(60.0, 28.0);
            frame(1.02, vec![Event::PointerMoved(pointer)]);
            frame(1.021, vec![]);
            frame(1.069, vec![]);
            assert_eq!(submitted(&ctx), 0);
            frame(1.075, vec![]);
            super::super::wait_for_tab_image_worker();
            assert_eq!(submitted(&ctx), 1);
            let prefetched = ready(&ctx, uri, source);
            assert_eq!(prefetched.size, vec2(640.0, 160.0));
            let click = |pressed| Event::PointerButton {
                pos: pointer,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(1.08, vec![click(true)]);
            let first = frame(1.09, vec![click(false)]);
            assert!(
                first
                    .shapes
                    .iter()
                    .any(|shape| uses_texture(&shape.shape, prefetched.id))
            );
            if source.is_none() {
                super::super::forget(super::super::LIGHTBOX_KEY);
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn lightbox_cache_evicts_the_least_recently_used_texture_and_deduplicates_hits() {
        let ctx = Context::default();
        let bytes = png();
        let uris = ["one.png", "two.png", "three.png", "four.png"];
        let prefetch = |uri| {
            let preview = SizedTexture::new(TextureId::Managed(0), vec2(80.0, 20.0));
            assert!(queue(
                &ctx,
                uri,
                Some(&bytes),
                vec2(640.0, 160.0),
                preview,
                2048
            ));
            super::super::wait_for_tab_image_worker();
        };
        for uri in &uris[..3] {
            prefetch(uri);
        }
        let evicted = ready(&ctx, uris[1], Some(&bytes));
        let _ = ready(&ctx, uris[2], Some(&bytes));
        let first = ready(&ctx, uris[0], Some(&bytes));
        prefetch(uris[3]);
        assert_eq!(cache(&ctx).lock().unwrap().entries.len(), 3);
        assert!(load(&ctx, uris[1], Some(&bytes)).is_none());
        assert!(ctx.tex_manager().read().meta(evicted.id).is_none());
        assert_eq!(ready(&ctx, uris[0], Some(&bytes)).id, first.id);
        assert!(ctx.tex_manager().read().meta(first.id).is_some());
        let different_bytes = png();
        assert!(load(&ctx, uris[0], Some(&different_bytes)).is_none());
        assert!(load(&Context::default(), uris[0], Some(&bytes)).is_none());
        prefetch(uris[0]);
        assert_eq!(submitted(&ctx), 4);
    }

    #[test]
    fn lightbox_worker_rejects_dimensions_and_encoded_bytes_above_the_limit() {
        let bytes = png();
        assert!(decode("wide.png", Some(&bytes), 639).is_none());
        assert!(decode("wide.png", Some(&bytes), 640).is_some());
        assert!(decode("large.png", Some(&vec![0; MAX_SOURCE_BYTES + 1]), 4096).is_none());
        assert!(fits(2048, 2048, 4096));
        assert!(!fits(2048, 2049, 4096));
    }
}
