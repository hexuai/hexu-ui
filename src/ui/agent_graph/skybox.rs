use super::{Camera, focal};
use eframe::egui_wgpu::{RenderState, Renderer};
use eframe::wgpu;
use egui::epaint::Vertex;
use egui::mutex::RwLock;
use egui::{Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureId, TextureOptions};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

// NASA Goddard Scientific Visualization Studio, Ernie Wright.
// https://science.nasa.gov/svs/deep-star-maps-2020/
const MAP: &[u8] = include_bytes!("../../../assets/milky-way.jpg");

/// A picture as the thread that made it hands it over.
pub(super) enum Loaded {
    Image(ColorImage, TextureOptions),
    Gpu(OnGpu),
}

pub(super) enum Texture {
    Egui(TextureHandle),
    Gpu(OnGpu),
}

/// A texture that egui draws with but does not own.
pub(super) struct OnGpu {
    id: TextureId,
    height: u32,
    renderer: Arc<RwLock<Renderer>>,
}

impl Drop for OnGpu {
    fn drop(&mut self) {
        self.renderer.write().free_texture(&self.id);
    }
}

impl Loaded {
    /// Copies a picture to the GPU of the window, if there is one. The 32 MB of the map take longer than
    /// most frames have, so it is for another thread than the one that draws. What egui uploads itself
    /// is there one frame later, and without its atlas a frame of the graph takes nine times as long.
    pub fn new(image: ColorImage, repeats: bool, render: Option<&RenderState>) -> Self {
        match render.and_then(|render| OnGpu::new(&image, repeats, render)) {
            Some(texture) => Self::Gpu(texture),
            None => Self::Image(image, if repeats { TextureOptions::LINEAR_REPEAT } else { TextureOptions::LINEAR }),
        }
    }

    pub fn texture(self, ctx: &egui::Context, name: &str) -> Texture {
        match self {
            Self::Image(image, options) => Texture::Egui(ctx.load_texture(name, image, options)),
            Self::Gpu(texture) => Texture::Gpu(texture),
        }
    }
}

impl OnGpu {
    fn new(image: &ColorImage, repeats: bool, render: &RenderState) -> Option<Self> {
        let [width, height] = image.resolution().map(|side| side as u32);
        let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let row = 4 * width;
        let stride = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        // The queue is locked while it copies what is written through it, and the window would wait.
        let buffer = render.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Agent graph"),
            size: u64::from(stride) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        {
            let mut mapped = buffer.get_mapped_range_mut(..).ok()?;
            let bytes: &[u8] = bytemuck::cast_slice(image.pixels());
            if row == stride {
                mapped.slice(..).copy_from_slice(bytes);
            } else {
                for (at, line) in bytes.chunks_exact(row as usize).enumerate() {
                    let start = at * stride as usize;
                    mapped.slice(start..start + line.len()).copy_from_slice(line);
                }
            }
        }
        buffer.unmap();
        let texture = render.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Agent graph"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // As egui has its own.
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut encoder = render.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: None },
            },
            texture.as_image_copy(),
            size,
        );
        render.queue.submit([encoder.finish()]);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let edge = if repeats { wgpu::AddressMode::Repeat } else { wgpu::AddressMode::ClampToEdge };
        let sampler = wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: edge,
            address_mode_v: edge,
            ..Default::default()
        };
        let id = render.renderer.write().register_native_texture_with_sampler_options(&render.device, &view, sampler);
        Some(Self { id, height, renderer: Arc::clone(&render.renderer) })
    }
}

impl Texture {
    pub fn id(&self) -> TextureId {
        match self {
            Self::Egui(texture) => texture.id(),
            Self::Gpu(texture) => texture.id,
        }
    }

    pub fn height(&self) -> f32 {
        match self {
            Self::Egui(texture) => texture.resolution()[1] as f32,
            Self::Gpu(texture) => texture.height as f32,
        }
    }
}

pub(super) fn image(limit: u32) -> Option<ColorImage> {
    let map = image::load_from_memory_with_format(MAP, image::ImageFormat::Jpeg).ok()?;
    let map = if map.width() > limit {
        map.resize(limit, limit, image::imageops::FilterType::Triangle)
    } else {
        map
    };
    let rgb = map.into_rgb8();
    Some(ColorImage::from_rgb(
        [rgb.width() as usize, rgb.height() as usize],
        rgb.as_raw(),
    ))
}

/// How many fields the grid has that carries the sky, in each direction.
pub(super) const STEPS: usize = 32;

/// The radius of the corners of the view.
pub(super) fn corner(view: Rect) -> f32 {
    crate::ui::CARD_RADIUS.min(view.width().min(view.height()) * 0.5)
}

pub(super) fn paint(painter: &Painter, view: Rect, camera: Camera, texture: &Texture) {
    if !view.is_positive() {
        return;
    }
    let (yaw, pitch) = camera.angles();
    let (yaw_sin, yaw_cos) = yaw.sin_cos();
    let (pitch_sin, pitch_cos) = pitch.sin_cos();
    let middle = camera.middle(view);
    let focal = focal(view);
    let radius = corner(view);
    let half_texel = 0.5 / texture.height();

    let vertex = |column: usize, row: usize| {
        let y = egui::lerp(view.y_range(), row as f32 / STEPS as f32);
        let edge = (radius - (y - view.top()).min(view.bottom() - y)).max(0.0);
        let inset = radius - (radius * radius - edge * edge).max(0.0).sqrt();
        let x = egui::lerp(
            view.left() + inset..=view.right() - inset,
            column as f32 / STEPS as f32,
        );
        let pos = Pos2::new(x, y);
        let ray = (pos - middle) / focal;
        let z = pitch_cos - ray.y * pitch_sin;
        let sky_x = ray.x * yaw_cos + z * yaw_sin;
        let sky_y = -pitch_sin - ray.y * pitch_cos;
        let sky_z = z * yaw_cos - ray.x * yaw_sin;
        let longitude = (0.65 + sky_x.atan2(sky_z) / TAU).rem_euclid(1.0);
        let latitude = sky_y.atan2(super::atlas::length(egui::Vec2::new(sky_x, sky_z)));
        let v = (0.5 - latitude / PI).clamp(half_texel, 1.0 - half_texel);
        // Dim the edges so the graph controls stay readable over bright star fields.
        let across = (x - view.center().x) / (view.width() * 0.5);
        let down = (y - view.center().y) / (view.height() * 0.5);
        let shade = 1.0 - 0.18 * across.powi(2) - 0.30 * down.powi(4);
        Vertex {
            pos,
            uv: Pos2::new(longitude, v),
            color: Color32::WHITE.gamma_multiply(shade),
        }
    };

    let mut mesh = Mesh::with_texture(texture.id());
    mesh.reserve_vertices(STEPS * STEPS * 4);
    mesh.reserve_triangles(STEPS * STEPS * 2);
    let mut top: [_; STEPS + 1] = std::array::from_fn(|column| vertex(column, 0));
    for row in 1..=STEPS {
        let bottom = std::array::from_fn(|column| vertex(column, row));
        for column in 0..STEPS {
            let mut quad = [
                top[column],
                top[column + 1],
                bottom[column],
                bottom[column + 1],
            ];
            let anchor = quad[0].uv.x;
            // Keep interpolation local when the quad crosses the longitude seam.
            for corner in &mut quad[1..] {
                corner.uv.x -= (corner.uv.x - anchor).round();
            }
            let base = mesh.vertices.len() as u32;
            mesh.vertices.extend(quad);
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base + 1, base + 3, base + 2);
        }
        top = bottom;
    }
    painter.add(Shape::mesh(mesh));
}
