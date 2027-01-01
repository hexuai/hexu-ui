//! Windows Vista Aero and macOS Liquid Glass GPU backdrops and retained-safe glass primitives.
//!
//! Design for maximum efficiency:
//! - Full-window Vista Aero aurora or macOS Liquid Glass optical backdrop renders in 1
//!   fullscreen-triangle wgpu draw call outside retained `pane.rs` panels (keeping all 5
//!   GPU-retained panes baked in VRAM).
//! - When `wgpu` is unavailable (`glow`, headless tests/bench), a thread-local cached `Arc<Mesh>`
//!   keyed by `(screen, material)` renders the matching backdrop with zero per-frame recomputation.
//! - Glass controls (pills, buttons, cards, orbs, meters, overlays) emit direct minimal-vertex
//!   `egui::Mesh`es (~20–30 verts each): zero `Shape::Callback` inside retained panes, zero
//!   pipeline switches, zero egui path tessellation overhead, and 100% GPU retention in `pane.rs`.

use crate::theme::{GlassKind, GlassMaterial, Palette};
use eframe::{egui_wgpu, wgpu};
use egui::{
    Color32, CornerRadius, Id, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
};
use std::cell::{Cell, RefCell};
use std::f32::consts::TAU;
use std::sync::{Arc, OnceLock};

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Whether this frame is drawn in a glass theme, for code that has no palette at hand.
pub fn is_active() -> bool {
    ACTIVE.with(Cell::get)
}

pub fn set_active(active: bool) {
    ACTIVE.with(|a| a.set(active));
}

/// Stores the desktop/iOS wgpu swapchain format for `glass.wgsl`.
pub fn set_target_format(ctx: &egui::Context, format: wgpu::TextureFormat) {
    ctx.data_mut(|data| data.insert_temp(Id::unique("hexu_ui_glass_target"), format));
}

fn target_format(ctx: &egui::Context) -> Option<wgpu::TextureFormat> {
    ctx.data(|d| d.get_temp::<wgpu::TextureFormat>(Id::unique("hexu_ui_glass_target")))
}

/// 8 `vec4f` uniform payload matching `glass.wgsl` (`Params`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlassUniforms {
    view: [f32; 4],
    state: [f32; 4],
    card: [f32; 4],
    metrics: [f32; 4],
    base: [f32; 4],
    teal: [f32; 4],
    cyan: [f32; 4],
    emerald: [f32; 4],
}

fn gamma_rgb(c: Color32) -> [f32; 4] {
    [
        f32::from(c.r()) / 255.0,
        f32::from(c.g()) / 255.0,
        f32::from(c.b()) / 255.0,
        1.0,
    ]
}

fn make_uniforms(
    screen: Rect,
    g: GlassMaterial,
    card: Option<(Rect, f32)>,
    pointer: Option<Pos2>,
    motion_on: bool,
    is_srgb: bool,
) -> GlassUniforms {
    let w = screen.width().max(1.0);
    let h = screen.height().max(1.0);
    let (px, py) = match pointer.filter(|_| motion_on) {
        Some(p) if screen.contains(p) => ((p.x - screen.min.x) / w, (p.y - screen.min.y) / h),
        _ => (-1.0, -1.0),
    };
    let (card_vec, radius) = match card {
        Some((r, rad)) => {
            let c = r.center();
            let half = r.size() * 0.5;
            ([c.x, c.y, half.x, half.y], rad)
        }
        None => ([0.0; 4], 0.0),
    };
    let style = match g.kind {
        GlassKind::VistaAero => 0.0,
        GlassKind::LiquidGlass => 1.0,
    };
    GlassUniforms {
        view: [w, h, screen.min.x, screen.min.y],
        state: [px, py, f32::from(is_srgb), f32::from(motion_on)],
        card: card_vec,
        // Only the shader takes the colour out, so that the baked backdrop holds for every share of it.
        metrics: [radius, style, crate::motion::desaturation(), 0.0],
        base: gamma_rgb(g.aurora_base),
        teal: gamma_rgb(g.aurora_teal),
        cyan: gamma_rgb(g.aurora_cyan),
        emerald: gamma_rgb(g.aurora_emerald),
    }
}

struct GlassCallback {
    format: wgpu::TextureFormat,
    /// Slot 0 = full-window backdrop, Slot 1 = card-edge corner cutout.
    slot: usize,
    uniforms: GlassUniforms,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BackdropKey {
    size_px: [u32; 2],
    style_bits: u32,
    base: [u32; 4],
    teal: [u32; 4],
    cyan: [u32; 4],
    emerald: [u32; 4],
}

impl BackdropKey {
    fn from(size_px: [u32; 2], u: &GlassUniforms) -> Self {
        Self {
            size_px,
            style_bits: u.metrics[1].to_bits(),
            base: u.base.map(f32::to_bits),
            teal: u.teal.map(f32::to_bits),
            cyan: u.cyan.map(f32::to_bits),
            emerald: u.emerald.map(f32::to_bits),
        }
    }
}

struct CachedBackdrop {
    key: BackdropKey,
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct GlassPipeline {
    pipeline: wgpu::RenderPipeline,
    bake_pipeline: wgpu::RenderPipeline,
    cached_pipeline: wgpu::RenderPipeline,
    cached_rim_pipeline: wgpu::RenderPipeline,
    cached_tex_layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    stride: u64,
    bindings: [wgpu::BindGroup; 3],
    cached: Option<CachedBackdrop>,
}

impl GlassPipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("glass.wgsl"));
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(256);
        let size = size_of::<GlassUniforms>() as u64;
        let stride = size.div_ceil(align) * align;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Liquid Glass uniforms"),
            size: stride * 3,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Liquid Glass uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(size),
                },
                count: None,
            }],
        });
        let cached_tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Liquid Glass cached backdrop layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            }],
        });
        let base_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Liquid Glass base layout"),
            bind_group_layouts: &[Some(&uniform_layout)],
            immediate_size: 0,
        });
        let cached_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Liquid Glass cached layout"),
            bind_group_layouts: &[Some(&uniform_layout), Some(&cached_tex_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Liquid Glass backdrop"),
            layout: Some(&base_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let bake_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Liquid Glass bake backdrop"),
            layout: Some(&base_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let cached_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Liquid Glass cached backdrop"),
            layout: Some(&cached_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment_cached"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let cached_rim_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Liquid Glass cached rim"),
            layout: Some(&cached_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment_rim_cached"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let bind = |slot: u64| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &uniform_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform,
                        offset: slot * stride,
                        size: std::num::NonZeroU64::new(size),
                    }),
                }],
            })
        };
        let bindings = [bind(0), bind(1), bind(2)];
        Self {
            pipeline,
            bake_pipeline,
            cached_pipeline,
            cached_rim_pipeline,
            cached_tex_layout,
            uniform,
            stride,
            bindings,
            cached: None,
        }
    }

    fn ensure_backdrop(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size_px: [u32; 2],
        uniforms: &GlassUniforms,
    ) {
        if size_px[0] == 0 || size_px[1] == 0 {
            return;
        }
        let key = BackdropKey::from(size_px, uniforms);
        if self.cached.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Liquid Glass static backdrop"),
            size: wgpu::Extent3d {
                width: size_px[0],
                height: size_px[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Liquid Glass static backdrop bind group"),
            layout: &self.cached_tex_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        // Bake static full-color gamma-space backdrop (no pointer caustic, linear conversion, or Zen grayscale).
        let static_u = GlassUniforms {
            state: [-1.0, -1.0, 0.0, 0.0],
            card: [0.0; 4],
            metrics: [uniforms.metrics[0], uniforms.metrics[1], 0.0, 0.0],
            ..*uniforms
        };
        queue.write_buffer(&self.uniform, self.stride * 2, bytemuck::bytes_of(&static_u));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Liquid Glass static backdrop bake"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.bake_pipeline);
        pass.set_bind_group(0, &self.bindings[2], &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.cached = Some(CachedBackdrop {
            key,
            _texture: texture,
            bind_group,
        });
    }
}

/// Exclude the rectangle where the rounded card shader always discards. Keep the original
/// viewport so the backdrop and the rim sample the same UVs, even on a partial redraw.
fn rim_strips(info: &egui::PaintCallbackInfo, uniforms: &GlassUniforms) -> Option<[[u32; 4]; 4]> {
    let view = info.viewport_in_pixels();
    let clip = info.clip_rect_in_pixels();
    let [w, h, x, y] = uniforms.view;
    let [cx, cy, half_w, half_h] = uniforms.card;
    // Past both the corner radius and the shader's 2.4 point cutoff, with a pixel to spare.
    let inset = uniforms.metrics[0].max(2.4);
    let span = |origin: i32, pixels: i32, size: f32, center: f32, half: f32, start: i32, len: i32| {
        let point = |at: f32| origin as f32 + at * (pixels as f32 / size);
        let left = (point(center - half + inset).ceil() as i32 + 1).max(start);
        let right = (point(center + half - inset).floor() as i32 - 1).min(start + len);
        (left < right).then_some([start, left, right, start + len].map(|v| v as u32))
    };
    let [l, x0, x1, r] = span(view.left_px, view.width_px, w, cx - x, half_w, clip.left_px, clip.width_px)?;
    let [t, y0, y1, b] = span(view.top_px, view.height_px, h, cy - y, half_h, clip.top_px, clip.height_px)?;
    Some([[l, t, r, y0], [l, y1, r, b], [l, y0, x0, y1], [x1, y0, r, y1]])
}

impl egui_wgpu::CallbackTrait for GlassCallback {
    fn note(&self, info: &egui::PaintCallbackInfo, notes: &mut egui_wgpu::damage::Notes<'_>) -> bool {
        let area = egui_wgpu::damage::pixels(info.clip_rect, info.pixels_per_point);
        let [width, height] = info.screen_size_px.map(|v| v as i32);
        let area = egui_wgpu::damage::overlap(area, [0, 0, width, height]);
        let viewport = [info.viewport.min.x, info.viewport.min.y, info.viewport.max.x, info.viewport.max.y];
        let look = (self.slot, bytemuck::bytes_of(&self.uniforms), viewport.map(f32::to_bits), area);
        notes.add(egui_wgpu::damage::Part { key: egui_wgpu::damage::key(look), area });
        true
    }

    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let gpu = resources
            .entry::<GlassPipeline>()
            .or_insert_with(|| GlassPipeline::new(device, self.format));
        let offset = (self.slot as u64) * gpu.stride;
        queue.write_buffer(&gpu.uniform, offset, bytemuck::bytes_of(&self.uniforms));
        gpu.ensure_backdrop(device, queue, encoder, screen.size_in_pixels, &self.uniforms);
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(gpu) = resources.get::<GlassPipeline>() {
            let vp = info.viewport_in_pixels();
            let cached_match = gpu.cached.as_ref().filter(|cached| {
                cached.key.size_px == info.screen_size_px
                    && vp.left_px == 0
                    && vp.top_px == 0
                    && vp.width_px == info.screen_size_px[0] as i32
                    && vp.height_px == info.screen_size_px[1] as i32
            });
            if self.slot == 0
                && self.uniforms.card[2] <= 0.0
                && let Some(cached) = cached_match
            {
                pass.set_pipeline(&gpu.cached_pipeline);
                pass.set_bind_group(0, &gpu.bindings[0], &[]);
                pass.set_bind_group(1, &cached.bind_group, &[]);
                pass.draw(0..3, 0..1);
                return;
            }
            if self.uniforms.card[2] > 0.0
                && let Some(cached) = cached_match
            {
                pass.set_pipeline(&gpu.cached_rim_pipeline);
                pass.set_bind_group(0, &gpu.bindings[self.slot], &[]);
                pass.set_bind_group(1, &cached.bind_group, &[]);
            } else {
                pass.set_pipeline(&gpu.pipeline);
                pass.set_bind_group(0, &gpu.bindings[self.slot], &[]);
            }
            if self.slot == 1 && let Some(strips) = rim_strips(&info, &self.uniforms) {
                for [left, top, right, bottom] in strips {
                    if left < right && top < bottom {
                        pass.set_scissor_rect(left, top, right - left, bottom - top);
                        pass.draw(0..3, 0..1);
                    }
                }
            } else {
                pass.draw(0..3, 0..1);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Analytical CPU mirror of `glass.wgsl` (for OpenGL/glow, headless, previews)
// ---------------------------------------------------------------------------

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Evaluates the exact same Vista Aero Aurora or macOS Liquid Glass backdrop field as `glass.wgsl`.
pub fn aurora_sample(u: f32, v: f32, g: GlassMaterial) -> Color32 {
    let rgb = |c: Color32| {
        [
            f32::from(c.r()) / 255.0,
            f32::from(c.g()) / 255.0,
            f32::from(c.b()) / 255.0,
        ]
    };
    let base = rgb(g.aurora_base);
    let teal = rgb(g.aurora_teal);
    let cyan = rgb(g.aurora_cyan);
    let emerald = rgb(g.aurora_emerald);

    match g.kind {
        GlassKind::VistaAero => {
            let grad = (v * 0.72 + u * 0.28).clamp(0.0, 1.0);
            let base_scale = 1.24 + (0.78 - 1.24) * grad;

            let w1 = v - (0.13 + 0.10 * (u * 3.15 + 0.35).sin() + 0.05 * u);
            let r1 = (-w1 * w1 * 20.0).exp2() * (0.48 + 0.52 * smoothstep(0.0, 0.88, u));

            let w2 = v - (0.66 - 0.18 * (u * 2.55 - 0.45).sin() - 0.09 * u);
            let r2 = (-w2 * w2 * 13.0).exp2() * (0.42 + 0.58 * (1.0 - u * 0.58));

            let horizon = (-v * 6.2).exp2() * (0.24 + 0.22 * (1.0 - (u - 0.32).abs()));

            let d = u * 0.76 + v * 0.64;
            let s1 = smoothstep(0.24, 0.345, d) * (1.0 - smoothstep(0.355, 0.52, d));
            let s2 = smoothstep(0.68, 0.725, d) * (1.0 - smoothstep(0.735, 0.83, d));
            let s3 = smoothstep(0.07, 0.115, d) * (1.0 - smoothstep(0.125, 0.21, d));
            let streak = (0.066 * s1 + 0.051 * s2 + 0.045 * s3) * (0.62 + 0.38 * (1.0 - v));

            let mix_white = [0.92, 0.98, 1.0];
            let mut out = [0u8; 3];
            for i in 0..3 {
                let streak_col = cyan[i] * 0.42 + mix_white[i] * 0.58;
                let val = base[i] * base_scale
                    + teal[i] * (0.44 * r1)
                    + emerald[i] * (0.28 * r2)
                    + cyan[i] * (0.19 * horizon)
                    + streak_col * streak;
                out[i] = (val.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
            Color32::from_rgb(out[0], out[1], out[2])
        }
        GlassKind::LiquidGlass => {
            let grad = (v * 0.58 + u * 0.42).clamp(0.0, 1.0);
            let base_scale = 1.06 + (0.91 - 1.06) * grad;

            let p1x = (u - 0.16) * 1.25;
            let p1y = (v - 0.14) * 1.55;
            let b1 = (-(p1x * p1x + p1y * p1y) * 4.2).exp2();

            let p2x = (u - 0.84) * 1.20;
            let p2y = (v - 0.28) * 1.40;
            let b2 = (-(p2x * p2x + p2y * p2y) * 3.8).exp2();

            let p3x = (u - 0.22) * 1.15;
            let p3y = (v - 0.84) * 1.45;
            let b3 = (-(p3x * p3x + p3y * p3y) * 4.0).exp2();

            let p4x = (u - 0.78) * 1.30;
            let p4y = (v - 0.88) * 1.50;
            let b4 = (-(p4x * p4x + p4y * p4y) * 4.6).exp2();

            let top_lift = (-v * 5.2).exp2() * (0.14 + 0.08 * (1.0 - (u - 0.5).abs()));

            let mix_f = |a: f32, b: f32, t: f32| a + (b - a) * t;
            let mut out = [0u8; 3];
            for i in 0..3 {
                let mut val = base[i] * base_scale;
                val = mix_f(val, cyan[i], 0.52 * b1);
                val = mix_f(val, teal[i], 0.42 * b2);
                val = mix_f(val, emerald[i], 0.38 * b3);
                val = mix_f(val, cyan[i], 0.28 * b4);
                val = mix_f(val, 1.0, top_lift);
                out[i] = (val.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
            Color32::from_rgb(out[0], out[1], out[2])
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BackdropCacheKey {
    rect: [u32; 4],
    material: GlassMaterial,
}

impl BackdropCacheKey {
    fn new(rect: Rect, material: GlassMaterial) -> Self {
        Self {
            rect: [
                rect.min.x.to_bits(),
                rect.min.y.to_bits(),
                rect.max.x.to_bits(),
                rect.max.y.to_bits(),
            ],
            material,
        }
    }
}

/// Returns cached vertex-colored aurora mesh for `rect` and `g` (zero rebuilds on cache hit).
pub fn cached_backdrop_mesh(rect: Rect, g: GlassMaterial) -> Arc<Mesh> {
    thread_local! {
        static CACHE: RefCell<Option<(BackdropCacheKey, Arc<Mesh>, u64)>> = const { RefCell::new(None) };
    }
    let key = BackdropCacheKey::new(rect, g);
    CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if let Some((k, mesh, hits)) = guard.as_mut()
            && *k == key
        {
            *hits = hits.wrapping_add(1);
            return Arc::clone(mesh);
        }
        let mesh = Arc::new(build_backdrop_mesh(rect, g, 20, 12));
        *guard = Some((key, Arc::clone(&mesh), 0));
        mesh
    })
}

fn build_backdrop_mesh(rect: Rect, g: GlassMaterial, cols: u32, rows: u32) -> Mesh {
    let mut mesh = Mesh::default();
    let cols = cols.max(1);
    let rows = rows.max(1);
    let vx = cols + 1;
    let vy = rows + 1;
    mesh.reserve_vertices((vx * vy) as usize);
    mesh.reserve_triangles((cols * rows * 2) as usize);
    let w = rect.width();
    let h = rect.height();
    for iy in 0..vy {
        let v = iy as f32 / rows as f32;
        let y = rect.min.y + h * v;
        for ix in 0..vx {
            let u = ix as f32 / cols as f32;
            let x = rect.min.x + w * u;
            mesh.colored_vertex(Pos2::new(x, y), aurora_sample(u, v, g));
        }
    }
    for iy in 0..rows {
        for ix in 0..cols {
            let a = iy * vx + ix;
            let b = a + 1;
            let c = a + vx;
            let d = c + 1;
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }
    }
    mesh
}

/// A small backdrop with round corners, for previews.
fn rounded_backdrop_mesh(rect: Rect, radius: CornerRadius, g: GlassMaterial) -> Mesh {
    const COLUMNS: u32 = 8;
    let [nw, ne, sw, se] = [radius.nw, radius.ne, radius.sw, radius.se].map(f32::from);
    // How far a corner of radius `r` cuts into a row that is `y` away from its side.
    let cut = |r: f32, y: f32| if y < r { r - (r * r - (r - y) * (r - y)).sqrt() } else { 0.0 };
    let height = rect.height();
    let mut rows: Vec<f32> = (0..=5).map(|i| height * i as f32 / 5.0).collect();
    for part in [0.05, 0.15, 0.35, 0.65, 1.0] {
        rows.extend([nw.max(ne) * part, height - sw.max(se) * part]);
    }
    rows.sort_by(f32::total_cmp);
    rows.dedup_by(|b, a| *b - *a < 0.01);

    let mut mesh = Mesh::default();
    for &y in &rows {
        let left = rect.left() + cut(nw, y).max(cut(sw, height - y));
        let right = rect.right() - cut(ne, y).max(cut(se, height - y));
        for column in 0..=COLUMNS {
            let x = egui::lerp(left..=right, column as f32 / COLUMNS as f32);
            let color = aurora_sample((x - rect.left()) / rect.width(), y / height, g);
            mesh.colored_vertex(Pos2::new(x, rect.top() + y), color);
        }
    }
    let across = COLUMNS + 1;
    for row in 0..rows.len() as u32 - 1 {
        for column in 0..COLUMNS {
            let a = row * across + column;
            mesh.add_triangle(a, a + 1, a + across);
            mesh.add_triangle(a + 1, a + across + 1, a + across);
        }
    }
    mesh
}

/// Builds the full-window shell aurora backdrop shape (1 GPU draw call on wgpu, cached mesh on CPU/GL).
pub fn shell_backdrop_shape(
    ctx: &egui::Context,
    screen: Rect,
    g: GlassMaterial,
    pointer: Option<Pos2>,
    motion_on: bool,
) -> Shape {
    if let Some(format) = target_format(ctx) {
        let uniforms = make_uniforms(screen, g, None, pointer, motion_on, format.is_srgb());
        Shape::Callback(egui_wgpu::Callback::new_paint_callback(
            screen,
            GlassCallback {
                format,
                slot: 0,
                uniforms,
            },
        ))
    } else {
        Shape::Mesh(cached_backdrop_mesh(screen, g))
    }
}

/// Paints seamless rounded-card corner cutouts + Liquid Glass Fresnel border over `card`.
pub fn paint_card_edge(
    painter: &Painter,
    screen: Rect,
    card: Rect,
    radius: f32,
    g: GlassMaterial,
    pointer: Option<Pos2>,
    motion_on: bool,
) {
    if let Some(format) = target_format(painter.ctx()) {
        let uniforms = make_uniforms(
            screen,
            g,
            Some((card, radius)),
            pointer,
            motion_on,
            format.is_srgb(),
        );
        // Clip to card bounds (expanded 1 pt for outer AA) while viewport stays full `screen`
        // so `v.uv` matches Mode 0 pixel-for-pixel across the 4 corners.
        painter
            .with_clip_rect(card.expand(1.0).intersect(painter.clip_rect()))
            .add(egui_wgpu::Callback::new_paint_callback(
                screen,
                GlassCallback {
                    format,
                    slot: 1,
                    uniforms,
                },
            ));
        return;
    }

    // CPU / OpenGL fallback: vertex-colored corner cutouts sampling exact `aurora_sample`.
    const STEPS: u32 = 8;
    let w = screen.width().max(1.0);
    let h = screen.height().max(1.0);
    let sample_at = |pt: Pos2| {
        aurora_sample(
            ((pt.x - screen.min.x) / w).clamp(0.0, 1.0),
            ((pt.y - screen.min.y) / h).clamp(0.0, 1.0),
            g,
        )
    };
    let mut mesh = Mesh::default();
    mesh.reserve_vertices((4 * (STEPS + 2)) as usize);
    mesh.reserve_triangles((4 * STEPS) as usize);
    for (i, corner) in [
        card.right_bottom(),
        card.left_bottom(),
        card.left_top(),
        card.right_top(),
    ]
    .into_iter()
    .enumerate()
    {
        let center = corner
            + Vec2::new(
                (card.center().x - corner.x).signum(),
                (card.center().y - corner.y).signum(),
            ) * radius;
        let first = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, sample_at(corner));
        for step in 0..=STEPS {
            let quarter = i as f32 + step as f32 / STEPS as f32;
            let on_arc = Vec2::angled(quarter * std::f32::consts::FRAC_PI_2) * radius;
            let pt = center + on_arc;
            mesh.colored_vertex(pt, sample_at(pt));
        }
        for step in 1..=STEPS {
            mesh.add_triangle(first, first + step, first + step + 1);
        }
    }
    painter.add(Shape::mesh(mesh));

    let cr = CornerRadius::same(radius.round() as u8);
    match g.kind {
        GlassKind::VistaAero => {
            painter.rect_stroke(card, cr, Stroke::new(1.0, g.rim_top.gamma_multiply(0.55)), StrokeKind::Inside);
            paint_top_specular_rim(painter, card, radius, g.rim_top.gamma_multiply(0.85));
        }
        GlassKind::LiquidGlass => {
            // Subtle cool separation hairline + bright pure-white optical inner catch-light.
            painter.rect_stroke(card, cr, Stroke::new(1.0, g.bevel_outer), StrokeKind::Inside);
            let inner_cr = CornerRadius::same((radius - 1.0).max(0.0).round() as u8);
            painter.rect_stroke(
                card.shrink(1.0),
                inner_cr,
                Stroke::new(1.0, g.rim_top.gamma_multiply(0.82)),
                StrokeKind::Inside,
            );
            paint_top_specular_rim(painter, card, radius, g.rim_top);
        }
    }
}

/// The color of the main content card at `at`, below the sheen at its top. What fades into the card
/// ends in it.
pub fn card_color(screen: Rect, at: Pos2, p: &Palette, g: GlassMaterial) -> Color32 {
    let u = ((at.x - screen.min.x) / screen.width().max(1.0)).clamp(0.0, 1.0);
    let v = ((at.y - screen.min.y) / screen.height().max(1.0)).clamp(0.0, 1.0);
    aurora_sample(u, v, g).blend(with_alpha(p.surface0, g.card_alpha))
}

/// Paints the fill of the main content card under code that lies on the shell backdrop, which is too
/// bright in places for the colors of the code. Does nothing in themes without glass.
pub fn paint_code_plate(painter: &Painter, rect: Rect, p: &Palette) {
    if let Some(g) = p.glass {
        painter.rect_filled(rect, CornerRadius::ZERO, with_alpha(p.surface0, g.card_alpha));
    }
}

/// The color of the code plate where the backdrop leaves the text the least contrast.
pub fn code_plate_color(p: &Palette) -> Option<Color32> {
    static COLORS: [OnceLock<Color32>; 2] = [OnceLock::new(), OnceLock::new()];
    let g = p.glass?;
    Some(*COLORS[g.kind as usize].get_or_init(|| {
        const STEPS: usize = 32;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::splat(STEPS as f32));
        let ink = if p.dark { Color32::WHITE } else { Color32::BLACK };
        (0..=STEPS)
            .flat_map(|x| (0..=STEPS).map(move |y| Pos2::new(x as f32, y as f32)))
            .map(|at| card_color(screen, at, p, g))
            .min_by(|a, b| crate::theme::contrast(*a, ink).total_cmp(&crate::theme::contrast(*b, ink)))
            .unwrap_or(p.surface0)
    }))
}

/// Paints the main content card's translucent glass backdrop + subtle top optical sheen.
pub fn paint_frosted_card_bg(painter: &Painter, card: Rect, radius: f32, p: &Palette, g: GlassMaterial) {
    type Key = ([u32; 4], u32, Color32, Color32, u8, u32, bool);
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(Key, Arc<Mesh>, Option<Arc<Mesh>>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let ctx = painter.ctx();
    let feathering = ctx.tessellation_options(|o| o.feathering);
    let base = with_alpha(p.surface0, g.card_alpha);
    let kind_tag = match g.kind {
        GlassKind::VistaAero => 0u8,
        GlassKind::LiquidGlass => 1u8,
    };
    let key: Key = (
        [
            card.min.x.to_bits(),
            card.min.y.to_bits(),
            card.max.x.to_bits(),
            card.max.y.to_bits(),
        ],
        radius.to_bits(),
        base,
        g.tint_top,
        kind_tag,
        ctx.pixels_per_point().to_bits(),
        feathering,
    );
    let (base_mesh, sheen_mesh) = CACHE.with_borrow_mut(|slot| {
        if let Some((k, bm, sm)) = slot.as_ref()
            && *k == key
        {
            return (Arc::clone(bm), sm.clone());
        }
        let cr = CornerRadius::same(radius.round() as u8);
        let bm = Arc::new(crate::ui::widgets::tessellated(
            ctx,
            Shape::rect_filled(card, cr, base),
        ));
        let (sheen_h, strength) = match g.kind {
            GlassKind::VistaAero => (card.height().min(72.0), 0.55),
            GlassKind::LiquidGlass => (card.height().min(56.0), 0.72),
        };
        let sm = (sheen_h > 4.0).then(|| {
            let top_band = Rect::from_min_size(card.min, Vec2::new(card.width(), sheen_h));
            Arc::new(rounded_top_gradient_mesh(
                top_band,
                radius,
                g.tint_top.gamma_multiply(strength),
                Color32::TRANSPARENT,
            ))
        });
        *slot = Some((key, Arc::clone(&bm), sm.clone()));
        (bm, sm)
    });
    painter.add(Shape::Mesh(base_mesh));
    if let Some(sm) = sheen_mesh {
        painter.add(Shape::Mesh(sm));
    }
}

// ---------------------------------------------------------------------------
// Retained-safe direct-mesh Liquid Glass surface primitives
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassStyle {
    /// Gliding selection pill (sidebar, tabs, explorer, segmented thumb, command palette).
    Pill,
    /// Primary glowing Vista Aero sapphire-aqua gel button.
    PrimaryButton,
    /// Frosted translucent secondary button.
    SecondaryButton,
    /// Subtle translucent glass hover wash.
    Hover,
    /// Ruby-tinted glass danger button.
    DangerButton,
    /// Recessed crystal input field / select well.
    Field,
}

#[inline]
fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

#[inline]
fn scale_alpha(c: Color32, factor: f32) -> Color32 {
    c.gamma_multiply(factor.clamp(0.0, 1.0))
}

#[inline]
fn corner_inset(y: f32, top: f32, bottom: f32, r: f32) -> f32 {
    if r <= 0.0 {
        return 0.0;
    }
    if y < top + r {
        let dy = (top + r) - y;
        r - (r * r - dy * dy).max(0.0).sqrt()
    } else if y > bottom - r {
        let dy = y - (bottom - r);
        r - (r * r - dy * dy).max(0.0).sqrt()
    } else {
        0.0
    }
}

/// How far down a corner its inner rows are, in radii: at 30 and 60 degrees of the arc.
const CORNER: [f32; 2] = [0.134, 0.5];

/// The width of the ring around a glass body.
const EDGE: f32 = 1.0;

/// A glass body with smooth edges. A mesh has hard ones, so it ends in a ring of its color `edge`,
/// whose edges the tessellator smooths. An opaque body lies on a filled shape instead, as thin ones
/// show gaps between mesh and ring in their corners.
fn smooth_body(rect: Rect, radius: f32, edge: Color32, body: impl FnOnce(Rect, f32) -> Mesh) -> [Shape; 2] {
    let corners = CornerRadius::same(radius.round() as u8);
    let under = if edge.is_opaque() {
        Shape::rect_filled(rect, corners, edge)
    } else {
        Shape::rect_stroke(rect, corners, Stroke::new(EDGE, edge), StrokeKind::Inside)
    };
    [under, Shape::mesh(body(rect.shrink(EDGE), (radius - EDGE).max(0.0)))]
}

/// Whether `painter` draws for a disabled control. The layers of a glass body would show through each
/// other there, so it is one flat shape.
fn is_faded(painter: &Painter) -> bool {
    painter.opacity() <= painter.ctx().global_style().visuals.disabled_alpha
}

/// Builds a single minimal-vertex rounded-rect mesh with vertical Vista Aero gloss cap,
/// body depth gradient, and top/bottom Fresnel highlights (20 verts, 18 tris).
pub fn build_glass_rect_mesh(
    rect: Rect,
    radius: f32,
    top_col: Color32,
    upper_mid_col: Color32,
    lower_mid_col: Color32,
    bottom_col: Color32,
    top_rim: Color32,
    bottom_rim: Color32,
) -> Mesh {
    let mut mesh = Mesh::default();
    let w = rect.width();
    let h = rect.height();
    if w <= 0.5 || h <= 0.5 {
        return mesh;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    let top = rect.top();
    let bottom = rect.bottom();
    let left = rect.left();
    let right = rect.right();

    // Normalized Y stops chosen to sample both rounded corners AND the Vista 48% gloss horizon.
    let mid_hi = (top + h * 0.47).clamp(top + 0.5, bottom - 0.5);
    let mid_lo = (top + h * 0.50).clamp(mid_hi, bottom - 0.5);
    let top_c1 = top + r * CORNER[0];
    let top_c2 = top + r * CORNER[1];
    let top_c3 = top + r;
    let bot_c1 = bottom - r;
    let bot_c2 = bottom - r * CORNER[1];
    let bot_c3 = bottom - r * CORNER[0];

    let color_at = |y: f32, upper_half: bool| -> Color32 {
        if upper_half {
            let t = ((y - top) / (mid_hi - top).max(0.5)).clamp(0.0, 1.0);
            top_col.lerp_to_gamma(upper_mid_col, t)
        } else {
            let t = ((y - mid_lo) / (bottom - mid_lo).max(0.5)).clamp(0.0, 1.0);
            lower_mid_col.lerp_to_gamma(bottom_col, t)
        }
    };

    // Fixed stack array of (y, color) scanlines (at most 10 rows => <= 20 vertices!).
    let mut rows: [(f32, Color32); 10] = [(0.0, Color32::TRANSPARENT); 10];
    let mut n = 0usize;
    let mut push = |y: f32, col: Color32| {
        let y = y.clamp(top, bottom);
        if n == 0 || y >= rows[n - 1].0 - 1e-4 {
            rows[n] = (y, col);
            n += 1;
        }
    };

    push(top, top_col);
    if r >= 2.5 && top_c1 < mid_hi {
        push(top_c1, color_at(top_c1, true));
    }
    if r >= 4.0 && top_c2 < mid_hi {
        push(top_c2, color_at(top_c2, true));
    }
    if r >= 1.5 && top_c3 < mid_hi {
        push(top_c3, color_at(top_c3, true));
    }
    push(mid_hi, upper_mid_col);
    push(mid_lo, lower_mid_col);
    if r >= 1.5 && bot_c1 > mid_lo {
        push(bot_c1, color_at(bot_c1, false));
    }
    if r >= 4.0 && bot_c2 > mid_lo {
        push(bot_c2, color_at(bot_c2, false));
    }
    if r >= 2.5 && bot_c3 > mid_lo {
        push(bot_c3, color_at(bot_c3, false));
    }
    push(bottom, bottom_col);

    // Extra 8 verts for tapered top specular rim + bottom caustic rim.
    let has_top_rim = top_rim.a() > 0 && w > r * 1.4 + 4.0 && h >= 8.0;
    let has_bot_rim = bottom_rim.a() > 0 && w > r * 1.4 + 4.0 && h >= 10.0;
    mesh.reserve_vertices(n * 2 + usize::from(has_top_rim) * 6 + usize::from(has_bot_rim) * 6);
    mesh.reserve_triangles(n.saturating_sub(1) * 2 + usize::from(has_top_rim) * 4 + usize::from(has_bot_rim) * 4);

    for &(y, col) in &rows[..n] {
        let inset = corner_inset(y, top, bottom, r);
        mesh.colored_vertex(Pos2::new(left + inset, y), col);
        mesh.colored_vertex(Pos2::new(right - inset, y), col);
    }
    for i in 0..n.saturating_sub(1) {
        if (rows[i + 1].0 - rows[i].0).abs() > 1e-4 {
            let a = (i * 2) as u32;
            mesh.add_triangle(a, a + 1, a + 2);
            mesh.add_triangle(a + 1, a + 3, a + 2);
        }
    }

    // Tapered top specular Fresnel meniscus (fades smoothly to transparent toward rounded corners).
    if has_top_rim {
        add_tapered_rim(&mut mesh, left, right, top, top + 1.1, r, top_rim);
    }
    if has_bot_rim {
        add_tapered_rim(&mut mesh, left, right, bottom - 1.1, bottom, r, bottom_rim);
    }
    mesh
}

/// Computes the effective corner radius for a glass control.
/// macOS Liquid Glass promotes horizontal buttons, tabs, and selection rows into smooth capsules.
#[inline]
pub fn effective_radius(rect: Rect, radius: f32, g: GlassMaterial, style: GlassStyle) -> f32 {
    if g.kind != GlassKind::LiquidGlass {
        return radius;
    }
    let h = rect.height();
    let w = rect.width();
    // Keep compact square controls (e.g. 14x14 checkboxes) rounded-square rather than circular.
    if w <= h + 4.0 && radius <= 4.0 {
        return radius.max(4.0);
    }
    match style {
        GlassStyle::Pill
        | GlassStyle::PrimaryButton
        | GlassStyle::SecondaryButton
        | GlassStyle::DangerButton
        | GlassStyle::Hover => {
            if h <= 42.0 {
                radius.max((h * 0.5).min(18.0))
            } else {
                radius.max(12.0)
            }
        }
        GlassStyle::Field => {
            if h <= 40.0 {
                radius.max((h * 0.42).min(12.0))
            } else {
                radius.max(10.0)
            }
        }
    }
}

/// Builds a smooth, continuous optical lens mesh for macOS Liquid Glass (no abrupt Vista Aero
/// 48% split horizon), with pure specular top catch-light and iridescent bottom edge refraction.
pub fn build_liquid_glass_rect_mesh(
    rect: Rect,
    radius: f32,
    top_col: Color32,
    mid_col: Color32,
    bottom_col: Color32,
    top_rim: Color32,
    bot_left_rim: Color32,
    bot_right_rim: Color32,
) -> Mesh {
    let mut mesh = Mesh::default();
    let w = rect.width();
    let h = rect.height();
    if w <= 0.5 || h <= 0.5 {
        return mesh;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    let top = rect.top();
    let bottom = rect.bottom();
    let left = rect.left();
    let right = rect.right();

    let mid = (top + h * 0.52).clamp(top + 0.5, bottom - 0.5);
    let top_c1 = top + r * CORNER[0];
    let top_c2 = top + r * CORNER[1];
    let top_c3 = top + r;
    let bot_c1 = bottom - r;
    let bot_c2 = bottom - r * CORNER[1];
    let bot_c3 = bottom - r * CORNER[0];

    let color_at = |y: f32| -> Color32 {
        if y <= mid {
            let t = ((y - top) / (mid - top).max(0.5)).clamp(0.0, 1.0);
            top_col.lerp_to_gamma(mid_col, t)
        } else {
            let t = ((y - mid) / (bottom - mid).max(0.5)).clamp(0.0, 1.0);
            mid_col.lerp_to_gamma(bottom_col, t)
        }
    };

    // At most 9 scanlines (<= 18 body verts).
    let mut rows: [(f32, Color32); 9] = [(0.0, Color32::TRANSPARENT); 9];
    let mut n = 0usize;
    let mut push = |y: f32, col: Color32| {
        let y = y.clamp(top, bottom);
        if n == 0 || y >= rows[n - 1].0 - 1e-4 {
            rows[n] = (y, col);
            n += 1;
        }
    };

    push(top, top_col);
    if r >= 2.5 && top_c1 < mid {
        push(top_c1, color_at(top_c1));
    }
    if r >= 4.0 && top_c2 < mid {
        push(top_c2, color_at(top_c2));
    }
    if r >= 1.5 && top_c3 < mid {
        push(top_c3, color_at(top_c3));
    }
    push(mid, mid_col);
    if r >= 1.5 && bot_c1 > mid {
        push(bot_c1, color_at(bot_c1));
    }
    if r >= 4.0 && bot_c2 > mid {
        push(bot_c2, color_at(bot_c2));
    }
    if r >= 2.5 && bot_c3 > mid {
        push(bot_c3, color_at(bot_c3));
    }
    push(bottom, bottom_col);

    let has_top_rim = top_rim.a() > 0 && w > r * 1.3 + 4.0 && h >= 8.0;
    let has_bot_rim = (bot_left_rim.a() > 0 || bot_right_rim.a() > 0) && w > r * 1.3 + 4.0 && h >= 10.0;
    mesh.reserve_vertices(n * 2 + usize::from(has_top_rim) * 8 + usize::from(has_bot_rim) * 8);
    mesh.reserve_triangles(n.saturating_sub(1) * 2 + usize::from(has_top_rim) * 6 + usize::from(has_bot_rim) * 6);

    for &(y, col) in &rows[..n] {
        let inset = corner_inset(y, top, bottom, r);
        mesh.colored_vertex(Pos2::new(left + inset, y), col);
        mesh.colored_vertex(Pos2::new(right - inset, y), col);
    }
    for i in 0..n.saturating_sub(1) {
        if (rows[i + 1].0 - rows[i].0).abs() > 1e-4 {
            let a = (i * 2) as u32;
            mesh.add_triangle(a, a + 1, a + 2);
            mesh.add_triangle(a + 1, a + 3, a + 2);
        }
    }

    if has_top_rim {
        add_tapered_rim_gradient(&mut mesh, left, right, top, top + 1.1, r, top_rim, top_rim);
    }
    if has_bot_rim {
        add_tapered_rim_gradient(&mut mesh, left, right, bottom - 1.1, bottom, r, bot_left_rim, bot_right_rim);
    }
    mesh
}

fn add_tapered_rim(mesh: &mut Mesh, left: f32, right: f32, y0: f32, y1: f32, r: f32, col: Color32) {
    add_tapered_rim_gradient(mesh, left, right, y0, y1, r, col, col);
}

fn add_tapered_rim_gradient(
    mesh: &mut Mesh,
    left: f32,
    right: f32,
    y0: f32,
    y1: f32,
    r: f32,
    left_col: Color32,
    right_col: Color32,
) {
    let pad = (r * 0.65).max(2.0);
    let x0 = left + pad;
    let x3 = right - pad;
    if x3 <= x0 + 2.0 {
        return;
    }
    let fade = ((x3 - x0) * 0.16).min(18.0);
    let x1 = x0 + fade;
    let x2 = x3 - fade;
    let clear = Color32::TRANSPARENT;
    let base = mesh.vertices.len() as u32;
    for (x, c) in [(x0, clear), (x1, left_col), (x2, right_col), (x3, clear)] {
        mesh.colored_vertex(Pos2::new(x, y0), c);
        mesh.colored_vertex(Pos2::new(x, y1), c);
    }
    for i in 0..3u32 {
        let a = base + i * 2;
        mesh.add_triangle(a, a + 2, a + 1);
        mesh.add_triangle(a + 1, a + 2, a + 3);
    }
}

/// Top-rounded translucent gradient strip (for card/dialog/composer/bubble top glass sheen).
fn rounded_top_gradient_mesh(rect: Rect, radius: f32, top_col: Color32, bot_col: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    let w = rect.width();
    let h = rect.height();
    if w <= 1.0 || h <= 1.0 {
        return mesh;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h));
    let top = rect.top();
    let bottom = rect.bottom();
    let left = rect.left();
    let right = rect.right();

    let stops = [
        top,
        (top + r * CORNER[0]).min(bottom),
        (top + r * CORNER[1]).min(bottom),
        (top + r).min(bottom),
        bottom,
    ];
    mesh.reserve_vertices(stops.len() * 2);
    mesh.reserve_triangles((stops.len() - 1) * 2);
    for y in stops {
        let t = ((y - top) / h).clamp(0.0, 1.0);
        let col = top_col.lerp_to_gamma(bot_col, t);
        let dy = ((top + r) - y).max(0.0);
        let inset = if dy > 0.0 {
            r - (r * r - dy * dy).max(0.0).sqrt()
        } else {
            0.0
        };
        mesh.colored_vertex(Pos2::new(left + inset, y), col);
        mesh.colored_vertex(Pos2::new(right - inset, y), col);
    }
    for i in 0..stops.len() - 1 {
        if stops[i + 1] > stops[i] + 1e-4 {
            let a = (i * 2) as u32;
            mesh.add_triangle(a, a + 1, a + 2);
            mesh.add_triangle(a + 1, a + 3, a + 2);
        }
    }
    mesh
}

/// Paints a single tapered top specular rim line inside a rounded rect.
pub fn paint_top_specular_rim(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    if rect.width() <= 6.0 || rect.height() <= 4.0 || color.a() == 0 {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(8);
    mesh.reserve_triangles(6);
    add_tapered_rim(&mut mesh, rect.left(), rect.right(), rect.top() + 0.75, rect.top() + 1.9, radius, color);
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// Builds a single `Shape` for a gliding `motion::Pill` in Vista Aero or macOS Liquid Glass style.
pub fn glass_pill_shape(rect: Rect, radius: f32, fill: Color32, g: GlassMaterial) -> Shape {
    let r = effective_radius(rect, radius, g, GlassStyle::Pill);
    let cr = CornerRadius::same(r.round() as u8);
    match g.kind {
        GlassKind::VistaAero => {
            let top = fill.blend(scale_alpha(g.sheen_top, 0.92));
            let upper_mid = fill.blend(scale_alpha(g.sheen_mid, 1.0));
            let lower_mid = fill.blend(scale_alpha(g.tint_bottom, 0.55));
            let bottom = fill.blend(scale_alpha(g.rim_bottom, 0.48));
            let edge = upper_mid.lerp_to_gamma(lower_mid, 0.5);
            let [ring, body] = smooth_body(rect, r, edge, |rect, r| {
                build_glass_rect_mesh(
                    rect,
                    r,
                    top,
                    upper_mid,
                    lower_mid,
                    bottom,
                    scale_alpha(g.rim_top, 0.85),
                    scale_alpha(g.rim_bottom, 0.65),
                )
            });
            Shape::Vec(vec![
                ring,
                body,
                Shape::rect_stroke(
                    rect,
                    cr,
                    Stroke::new(1.0, scale_alpha(g.rim_top, 0.46)),
                    StrokeKind::Inside,
                ),
            ])
        }
        GlassKind::LiquidGlass => {
            // Luminous frosted crystal capsule with crisp white top specular and iridescent bottom edge.
            let top = with_alpha(Color32::WHITE, 232);
            let mid = with_alpha(fill.lerp_to_gamma(Color32::WHITE, 0.55), 212);
            let bottom = with_alpha(fill.lerp_to_gamma(Color32::from_rgb(0xE2, 0xEE, 0xFF), 0.35), 218);
            let prism_left = Color32::from_rgba_unmultiplied(0x88, 0xD2, 0xFF, 115);
            let prism_right = Color32::from_rgba_unmultiplied(0xD2, 0xB8, 0xFF, 110);
            let [ring, body] = smooth_body(rect, r, mid, |rect, r| {
                build_liquid_glass_rect_mesh(
                    rect,
                    r,
                    top,
                    mid,
                    bottom,
                    scale_alpha(Color32::WHITE, 0.95),
                    prism_left,
                    prism_right,
                )
            });
            let inner_cr = CornerRadius::same((r - 1.0).max(0.0).round() as u8);
            Shape::Vec(vec![
                ring,
                body,
                Shape::rect_stroke(
                    rect,
                    cr,
                    Stroke::new(1.0, g.bevel_outer),
                    StrokeKind::Inside,
                ),
                Shape::rect_stroke(
                    rect.shrink(1.0),
                    inner_cr,
                    Stroke::new(1.0, scale_alpha(Color32::WHITE, 0.82)),
                    StrokeKind::Inside,
                ),
            ])
        }
    }
}

/// Paints a Windows Vista Aero or macOS Liquid Glass styled rounded control.
pub fn paint_glass_control(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    p: &Palette,
    g: GlassMaterial,
    style: GlassStyle,
    base_fill: Color32,
    glow: f32,
) {
    let glow = glow.clamp(0.0, 1.0);
    let r = effective_radius(rect, radius, g, style);
    if g.kind == GlassKind::LiquidGlass {
        paint_liquid_glass_control(painter, rect, r, p, g, style, base_fill, glow);
        return;
    }
    let (top, upper_mid, lower_mid, bottom, top_rim, bot_rim, border) = match style {
        GlassStyle::PrimaryButton => {
            let base = p.accent.lerp_to_gamma(p.accent_hover, glow);
            let top = base.blend(scale_alpha(Color32::WHITE, 0.34 + 0.10 * glow));
            let upper_mid = base.blend(scale_alpha(Color32::WHITE, 0.12 + 0.05 * glow));
            let lower_mid = base.lerp_to_gamma(g.aurora_base, 0.18);
            let bottom = base.lerp_to_gamma(g.glow_accent, 0.24 + 0.12 * glow);
            let top_rim = scale_alpha(Color32::WHITE, 0.72 + 0.18 * glow);
            let bot_rim = scale_alpha(g.glow_accent, 0.55 + 0.20 * glow);
            let border = scale_alpha(g.rim_top, 0.58 + 0.25 * glow);
            (top, upper_mid, lower_mid, bottom, top_rim, bot_rim, border)
        }
        GlassStyle::SecondaryButton => {
            let base = with_alpha(p.surface2, (165.0 + 45.0 * glow) as u8);
            let top = base.blend(scale_alpha(g.sheen_top, 0.75 + 0.35 * glow));
            let upper_mid = base.blend(scale_alpha(g.sheen_mid, 0.8 + 0.3 * glow));
            let lower_mid = base.blend(scale_alpha(g.tint_bottom, 0.45));
            let bottom = base.blend(scale_alpha(g.rim_bottom, 0.28 + 0.22 * glow));
            let top_rim = scale_alpha(g.rim_top, 0.62 + 0.28 * glow);
            let bot_rim = scale_alpha(g.rim_bottom, 0.35 + 0.25 * glow);
            let border = scale_alpha(g.rim_top, 0.38 + 0.28 * glow);
            (top, upper_mid, lower_mid, bottom, top_rim, bot_rim, border)
        }
        GlassStyle::DangerButton => {
            let a = (32.0 + 96.0 * glow) as u8;
            let base = with_alpha(p.destructive, a);
            let top = base.blend(scale_alpha(Color32::WHITE, 0.18 * glow));
            let upper_mid = base;
            let lower_mid = base;
            let bottom = base.blend(scale_alpha(p.status_danger, 0.18 * glow));
            let top_rim = scale_alpha(Color32::WHITE, 0.22 + 0.35 * glow);
            let bot_rim = scale_alpha(p.status_danger, 0.20 + 0.25 * glow);
            let border = p.border_accent.lerp_to_gamma(p.status_danger.gamma_multiply(0.75), glow);
            (top, upper_mid, lower_mid, bottom, top_rim, bot_rim, border)
        }
        GlassStyle::Hover => {
            if glow <= 0.005 {
                return;
            }
            let top = scale_alpha(g.sheen_top, 0.58 * glow);
            let upper_mid = scale_alpha(g.sheen_mid, 0.72 * glow);
            let lower_mid = scale_alpha(g.tint_top, 0.34 * glow);
            let bottom = scale_alpha(g.rim_bottom, 0.22 * glow);
            let top_rim = scale_alpha(g.rim_top, 0.42 * glow);
            let bot_rim = Color32::TRANSPARENT;
            let border = scale_alpha(g.rim_top, 0.22 * glow);
            (top, upper_mid, lower_mid, bottom, top_rim, bot_rim, border)
        }
        GlassStyle::Pill => {
            let top = base_fill.blend(scale_alpha(g.sheen_top, 0.90));
            let upper_mid = base_fill.blend(g.sheen_mid);
            let lower_mid = base_fill.blend(scale_alpha(g.tint_bottom, 0.50));
            let bottom = base_fill.blend(scale_alpha(g.rim_bottom, 0.45));
            (
                top,
                upper_mid,
                lower_mid,
                bottom,
                scale_alpha(g.rim_top, 0.80),
                scale_alpha(g.rim_bottom, 0.60),
                scale_alpha(g.rim_top, 0.44),
            )
        }
        GlassStyle::Field => {
            let top = with_alpha(g.aurora_base, 140);
            let upper_mid = with_alpha(g.aurora_base, 118);
            let lower_mid = with_alpha(p.surface0, 128);
            let bottom = with_alpha(p.surface1, 138);
            let top_rim = Color32::from_black_alpha(64);
            let bot_rim = scale_alpha(g.rim_top, 0.30);
            (top, upper_mid, lower_mid, bottom, top_rim, bot_rim, Color32::TRANSPARENT)
        }
    };

    let middle = upper_mid.lerp_to_gamma(lower_mid, 0.5);
    let cr = CornerRadius::same(r.round() as u8);
    if is_faded(painter) {
        painter.rect(rect, cr, middle, Stroke::new(1.0, border), StrokeKind::Inside);
        return;
    }
    painter.extend(smooth_body(rect, r, middle, |rect, r| {
        build_glass_rect_mesh(rect, r, top, upper_mid, lower_mid, bottom, top_rim, bot_rim)
    }));
    if border.a() > 0 {
        painter.rect_stroke(rect, cr, Stroke::new(1.0, border), StrokeKind::Inside);
    }
}

fn paint_liquid_glass_control(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    p: &Palette,
    g: GlassMaterial,
    style: GlassStyle,
    base_fill: Color32,
    glow: f32,
) {
    let prism_l = Color32::from_rgba_unmultiplied(0x88, 0xD2, 0xFF, (74.0 + 44.0 * glow) as u8);
    let prism_r = Color32::from_rgba_unmultiplied(0xD2, 0xB8, 0xFF, (70.0 + 40.0 * glow) as u8);
    let (top, mid, bottom, top_rim, bot_l, bot_r, outer_border, inner_border) = match style {
        GlassStyle::PrimaryButton => {
            let base = p.accent.lerp_to_gamma(p.accent_hover, glow);
            let top = base.blend(scale_alpha(Color32::WHITE, 0.20 + 0.08 * glow));
            let mid = base;
            let bottom = base.lerp_to_gamma(g.glow_accent, 0.16 + 0.10 * glow);
            (
                top,
                mid,
                bottom,
                scale_alpha(Color32::WHITE, 0.72 + 0.18 * glow),
                scale_alpha(Color32::from_rgb(0xA4, 0xDE, 0xFF), 0.45 + 0.15 * glow),
                scale_alpha(Color32::from_rgb(0xD2, 0xCC, 0xFF), 0.40 + 0.15 * glow),
                Color32::from_rgba_unmultiplied(0x06, 0x3A, 0x88, 72),
                scale_alpha(Color32::WHITE, 0.34 + 0.14 * glow),
            )
        }
        GlassStyle::SecondaryButton => {
            let a = (188.0 + 36.0 * glow) as u8;
            let top = with_alpha(Color32::WHITE, a.saturating_add(14));
            let mid = with_alpha(p.surface0, a);
            let bottom = with_alpha(p.surface2, a);
            (
                top,
                mid,
                bottom,
                scale_alpha(Color32::WHITE, 0.90),
                prism_l,
                prism_r,
                g.bevel_outer,
                scale_alpha(Color32::WHITE, 0.72),
            )
        }
        GlassStyle::DangerButton => {
            let a = (24.0 + 36.0 * glow) as u8;
            let base = with_alpha(p.destructive, a);
            let top = with_alpha(Color32::WHITE, 160).blend(base);
            let mid = with_alpha(p.surface0, 170).blend(base);
            let bottom = with_alpha(p.surface1, 180).blend(base);
            let rim = scale_alpha(p.destructive, 0.35 + 0.35 * glow);
            (
                top,
                mid,
                bottom,
                scale_alpha(Color32::WHITE, 0.80),
                rim,
                rim,
                p.border_accent.lerp_to_gamma(p.status_danger.gamma_multiply(0.65), glow),
                scale_alpha(Color32::WHITE, 0.55),
            )
        }
        GlassStyle::Hover => {
            if glow <= 0.005 {
                return;
            }
            let top = with_alpha(Color32::WHITE, (132.0 * glow) as u8);
            let mid = with_alpha(Color32::from_rgb(0xEE, 0xF4, 0xFF), (104.0 * glow) as u8);
            let bottom = with_alpha(Color32::from_rgb(0xE0, 0xEC, 0xFC), (92.0 * glow) as u8);
            (
                top,
                mid,
                bottom,
                scale_alpha(Color32::WHITE, 0.65 * glow),
                Color32::TRANSPARENT,
                Color32::TRANSPARENT,
                scale_alpha(g.bevel_outer, 0.65 * glow),
                Color32::TRANSPARENT,
            )
        }
        GlassStyle::Pill => {
            // The tints of active buttons are translucent, and their channels dark by themselves.
            let base = p.surface1.blend(base_fill);
            let top = with_alpha(Color32::WHITE, 232);
            let mid = with_alpha(base.lerp_to_gamma(Color32::WHITE, 0.55), 214);
            let bottom = with_alpha(base.lerp_to_gamma(p.surface2, 0.28), 218);
            (
                top,
                mid,
                bottom,
                scale_alpha(Color32::WHITE, 0.94),
                prism_l,
                prism_r,
                g.bevel_outer,
                scale_alpha(Color32::WHITE, 0.78),
            )
        }
        GlassStyle::Field => {
            // Without a border around it, a seam between a mesh and its ring would show.
            painter.rect_filled(rect, CornerRadius::same(radius.round() as u8), with_alpha(p.surface0, 202));
            let half = Rect::from_min_size(rect.min, Vec2::new(rect.width(), rect.height() * 0.5));
            let shade = with_alpha(p.surface4, 74);
            painter.add(Shape::mesh(rounded_top_gradient_mesh(half, radius, shade, Color32::TRANSPARENT)));
            return;
        }
    };

    let cr = CornerRadius::same(radius.round() as u8);
    if is_faded(painter) {
        painter.rect(rect, cr, mid, Stroke::new(1.0, outer_border), StrokeKind::Inside);
        return;
    }
    painter.extend(smooth_body(rect, radius, mid, |rect, r| {
        build_liquid_glass_rect_mesh(rect, r, top, mid, bottom, top_rim, bot_l, bot_r)
    }));
    if outer_border.a() > 0 {
        painter.rect_stroke(rect, cr, Stroke::new(1.0, outer_border), StrokeKind::Inside);
    }
    if inner_border.a() > 0 && rect.width() > 4.0 && rect.height() > 4.0 {
        let inner_cr = CornerRadius::same((radius - 1.0).max(0.0).round() as u8);
        painter.rect_stroke(
            rect.shrink(1.0),
            inner_cr,
            Stroke::new(1.0, inner_border),
            StrokeKind::Inside,
        );
    }
}

/// Paints an elevated Liquid Glass sheen + crisp top Fresnel catch-light over an existing Frame rect.
pub fn paint_glass_overlay_chrome(painter: &Painter, rect: Rect, radius: f32, g: GlassMaterial, strength: f32) {
    if rect.width() <= 6.0 || rect.height() <= 6.0 {
        return;
    }
    let sheen_h = (rect.height() * 0.36).clamp(10.0, 44.0);
    let band = Rect::from_min_size(rect.min, Vec2::new(rect.width(), sheen_h));
    let mesh = rounded_top_gradient_mesh(
        band,
        radius,
        scale_alpha(g.sheen_top, 0.52 * strength),
        Color32::TRANSPARENT,
    );
    painter.add(Shape::mesh(mesh));
    paint_top_specular_rim(painter, rect, radius, scale_alpha(g.rim_top, 0.85 * strength));
}

/// Adds a disc that is shaded from `middle` to the color of `rim` at each angle. Its last point
/// outwards fades, as a mesh has hard edges otherwise.
fn add_disc(mesh: &mut Mesh, center: Pos2, radius: f32, middle: (Pos2, Color32), rim: impl Fn(f32) -> Color32) {
    const SEGS: u32 = 12;
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(middle.0, middle.1);
    for i in 0..SEGS {
        let angle = TAU * i as f32 / SEGS as f32;
        let out = Vec2::angled(angle);
        mesh.colored_vertex(center + out * (radius - 0.5), rim(angle));
        mesh.colored_vertex(center + out * (radius + 0.5), Color32::TRANSPARENT);
    }
    for i in 0..SEGS {
        let (a, b) = (base + 1 + 2 * i, base + 1 + 2 * ((i + 1) % SEGS));
        mesh.add_triangle(base, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
}

/// Adds an ellipse of light, brightest at `top`, that fades towards its edge.
fn add_glint(mesh: &mut Mesh, center: Pos2, radii: Vec2, top: (Pos2, Color32)) {
    const SEGS: u32 = 10;
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(top.0, top.1);
    for i in 0..SEGS {
        let at = Vec2::angled(TAU * i as f32 / SEGS as f32) * radii;
        mesh.colored_vertex(center + at, Color32::TRANSPARENT);
        mesh.add_triangle(base, base + 1 + i, base + 1 + (i + 1) % SEGS);
    }
}

/// Paints a glowing Vista Aero gel orb or a smooth macOS Liquid Glass optical lens bead.
pub fn paint_glass_orb(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    fill: Color32,
    g: GlassMaterial,
    glow: f32,
) {
    if radius <= 1.0 {
        return;
    }
    let mut mesh = Mesh::default();

    match g.kind {
        GlassKind::VistaAero => {
            // Base sphere: luminous center-lower aqua bounce tapering to richer rim.
            let inner = fill.lerp_to_gamma(g.glow_accent, 0.22 + 0.16 * glow);
            let rim = fill.lerp_to_gamma(g.aurora_base, 0.22);
            let center_shift = Pos2::new(center.x, center.y + radius * 0.14);
            add_disc(&mut mesh, center, radius, (center_shift, inner), |a| {
                rim.lerp_to_gamma(g.glow_accent, a.sin().max(0.0) * (0.24 + 0.14 * glow))
            });

            // Upper specular reflection (classic Vista Aero glass orb highlight). It ends above the
            // icon of a button: a white stop square that runs into it looks like a trash can.
            let dome_center = Pos2::new(center.x, center.y - radius * 0.62);
            let rx = radius * 0.64;
            let ry = radius * 0.28;
            let top = Pos2::new(dome_center.x, dome_center.y - ry * 0.25);
            let shine = scale_alpha(Color32::WHITE, 0.5 + 0.18 * glow);
            add_glint(&mut mesh, dome_center, Vec2::new(rx, ry), (top, shine));

            painter.add(Shape::mesh(mesh));
            painter.circle_stroke(
                center,
                radius - 0.5,
                Stroke::new(1.0, scale_alpha(g.rim_top, 0.58 + 0.24 * glow)),
            );
        }
        GlassKind::LiquidGlass => {
            // Smooth optical crystal lens bead: luminous center fading gently toward refractive rim.
            let inner = fill.lerp_to_gamma(Color32::WHITE, 0.18 + 0.10 * glow);
            let rim = fill.lerp_to_gamma(Color32::from_rgb(0xC8, 0xDC, 0xF8), 0.16);
            let center_shift = Pos2::new(center.x, center.y - radius * 0.08);
            add_disc(&mut mesh, center, radius, (center_shift, inner), |a| {
                rim.lerp_to_gamma(Color32::WHITE, (-a.sin()).max(0.0) * (0.28 + 0.12 * glow))
            });

            // Soft upper-left optical glint (gentle crescent, not Vista's bold dome).
            let glint_center = Pos2::new(center.x - radius * 0.12, center.y - radius * 0.36);
            let rx = radius * 0.56;
            let ry = radius * 0.34;
            let shine = scale_alpha(Color32::WHITE, 0.52 + 0.18 * glow);
            add_glint(&mut mesh, glint_center, Vec2::new(rx, ry), (glint_center, shine));

            painter.add(Shape::mesh(mesh));
            // Subtle cool outer ring keeps light glass beads crisp on pale surfaces.
            painter.circle_stroke(center, (radius - 0.5).max(0.5), Stroke::new(1.0, g.bevel_outer));
            painter.circle_stroke(
                center,
                (radius - 1.5).max(0.5),
                Stroke::new(1.0, scale_alpha(Color32::WHITE, 0.65 + 0.15 * glow)),
            );
        }
    }
}

/// Paints a Vista Aero glossy gel progress meter or a macOS Liquid Glass capsule lens meter.
pub fn paint_glass_meter(painter: &Painter, rect: Rect, fraction: f32, fill: Color32, g: GlassMaterial) {
    let radius = rect.height() * 0.5;
    let cr = CornerRadius::same(radius as u8);
    match g.kind {
        GlassKind::VistaAero => {
            painter.rect(
                rect,
                cr,
                with_alpha(g.aurora_base, 130),
                Stroke::new(1.0, scale_alpha(g.rim_top, 0.28)),
                StrokeKind::Inside,
            );
            if fraction > 0.0 {
                let filled = Rect::from_min_size(
                    rect.min,
                    Vec2::new((rect.width() * fraction).max(rect.height()), rect.height()),
                );
                let top = fill.blend(scale_alpha(Color32::WHITE, 0.42));
                let upper_mid = fill.blend(scale_alpha(Color32::WHITE, 0.14));
                let lower_mid = fill;
                let bottom = fill.lerp_to_gamma(Color32::WHITE, 0.16);
                painter.extend(smooth_body(filled, radius, upper_mid, |rect, r| {
                    let rim = scale_alpha(Color32::WHITE, 0.65);
                    build_glass_rect_mesh(rect, r, top, upper_mid, lower_mid, bottom, rim, Color32::TRANSPARENT)
                }));
            }
        }
        GlassKind::LiquidGlass => {
            painter.rect(
                rect,
                cr,
                Color32::from_rgba_unmultiplied(0x10, 0x24, 0x44, 24),
                Stroke::new(1.0, g.bevel_outer),
                StrokeKind::Inside,
            );
            if fraction > 0.0 {
                let filled = Rect::from_min_size(
                    rect.min,
                    Vec2::new((rect.width() * fraction).max(rect.height()), rect.height()),
                );
                let top = fill.blend(scale_alpha(Color32::WHITE, 0.26));
                let mid = fill;
                let bottom = fill.lerp_to_gamma(g.glow_accent, 0.20);
                painter.extend(smooth_body(filled, radius, mid, |rect, r| {
                    let (rim, none) = (scale_alpha(Color32::WHITE, 0.60), Color32::TRANSPARENT);
                    build_liquid_glass_rect_mesh(rect, r, top, mid, bottom, rim, none, none)
                }));
            }
        }
    }
}

/// Paints an aurora glass sky + diagonal Aero reflection streaks for theme previews.
pub fn paint_preview_aurora(painter: &Painter, rect: Rect, radius: CornerRadius, g: GlassMaterial) {
    painter.add(Shape::mesh(rounded_backdrop_mesh(rect, radius, g)));
    // Crisp top specular sheen bar across the preview header.
    paint_top_specular_rim(painter, rect, f32::from(radius.nw), scale_alpha(g.rim_top, 0.78));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    #[test]
    fn the_rim_skips_the_interior_and_keeps_the_same_pixels() {
        use crate::ui::shader::offscreen;
        let Some(render) = offscreen::render_state() else { return };
        let size = Vec2::new(640.0, 400.0);
        for scale in [1.0, 1.25, 1.75] {
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(Pos2::ZERO, size / scale);
            let card = screen.shrink(14.25);
            let full = card.expand(1.0);
            let damage = full.with_max_y(full.center().y).with_min_x(full.center().x);
            for material in [GlassMaterial::vista_aero(), GlassMaterial::liquid_glass()] {
                let format = render.target_format;
                let uniforms = make_uniforms(screen, material, Some((card, 10.0)), Some(card.min), true, format.is_srgb());
                for clip_rect in [full, damage] {
                    let info = egui::PaintCallbackInfo {
                        viewport: screen, clip_rect, pixels_per_point: scale, screen_size_px: [640, 400],
                    };
                    let clip = info.clip_rect_in_pixels();
                    let strips = rim_strips(&info, &uniforms).unwrap();
                    let area: u32 = strips.iter().map(|[l, t, r, b]| (r - l) * (b - t)).sum();
                    assert!(area * 3 < (clip.width_px * clip.height_px) as u32);
                    let draw = |slot| {
                        let input = egui::RawInput {
                            screen_rect: Some(screen),
                            viewports: std::iter::once((
                                egui::ViewportId::ROOT,
                                egui::ViewportInfo { native_pixels_per_point: Some(scale), ..Default::default() },
                            )).collect(),
                            ..Default::default()
                        };
                        let out = ctx.run_ui(input, |ui| {
                            let cb = GlassCallback { format, slot, uniforms };
                            ui.painter_at(clip_rect).add(egui_wgpu::Callback::new_paint_callback(screen, cb));
                        });
                        assert_eq!(out.pixels_per_point, scale);
                        offscreen::pixels(&ctx, &render, out, size, wgpu::Color::BLACK)
                    };
                    // Both slots use the same shader. Slot zero draws the whole clip.
                    let reference = draw(0);
                    let actual = draw(1);
                    assert!(reference.chunks_exact(4).any(|p| p[0] != 0));
                    assert!(actual == reference, "scale {scale}, clip {clip_rect:?}");
                }
            }
        }
    }

    #[test]
    fn glass_rect_mesh_stays_within_bounds_and_vertex_budget() {
        let rect = Rect::from_min_size(Pos2::new(20.0, 40.0), Vec2::new(180.0, 32.0));
        let vista = GlassMaterial::vista_aero();
        let vista_mesh = build_glass_rect_mesh(
            rect,
            6.0,
            vista.sheen_top,
            vista.sheen_mid,
            vista.tint_bottom,
            vista.rim_bottom,
            vista.rim_top,
            vista.rim_bottom,
        );
        let liquid = GlassMaterial::liquid_glass();
        let liquid_mesh = build_liquid_glass_rect_mesh(
            rect,
            16.0,
            liquid.sheen_top,
            liquid.sheen_mid,
            liquid.tint_bottom,
            liquid.rim_top,
            liquid.rim_bottom,
            liquid.aurora_emerald,
        );
        for (label, mesh) in [("vista", vista_mesh), ("liquid", liquid_mesh)] {
            assert!(mesh.is_valid(), "{label}");
            assert!(!mesh.is_empty(), "{label}");
            // Work-count guard: single glass control stays compact (<= 36 verts, <= 32 tris).
            assert!(mesh.vertices.len() <= 36, "{label} vertices: {}", mesh.vertices.len());
            assert!(mesh.indices.len() / 3 <= 32, "{label} triangles: {}", mesh.indices.len() / 3);
            let bounds = rect.expand(0.01);
            for v in &mesh.vertices {
                assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                assert!(bounds.contains(v.pos), "{label} vertex {:?} outside {:?}", v.pos, rect);
            }
        }
    }

    #[test]
    fn a_preview_has_nothing_outside_its_round_corners() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(200.0, 68.0));
        let top = CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
        for g in [GlassMaterial::vista_aero(), GlassMaterial::liquid_glass()] {
            for radius in [top, CornerRadius::same(5), CornerRadius::ZERO] {
                let mesh = rounded_backdrop_mesh(rect, radius, g);
                assert!(mesh.is_valid());
                let corners = [
                    (rect.left_top(), Vec2::new(1.0, 1.0), radius.nw),
                    (rect.right_top(), Vec2::new(-1.0, 1.0), radius.ne),
                    (rect.left_bottom(), Vec2::new(1.0, -1.0), radius.sw),
                    (rect.right_bottom(), Vec2::new(-1.0, -1.0), radius.se),
                ];
                for (corner, inwards, r) in corners {
                    let r = f32::from(r);
                    let nearest = mesh
                        .vertices
                        .iter()
                        .map(|vertex| (vertex.pos - corner) * inwards)
                        .filter(|at| at.x < r && at.y < r)
                        .map(|at| (Vec2::splat(r) - at).length())
                        .fold(0.0, f32::max);
                    assert!(nearest <= r + 0.01, "{:?} {radius:?}: {nearest}", g.kind);
                }
                assert_eq!(mesh.calc_bounds(), rect);
            }
        }
    }

    #[test]
    fn the_light_on_an_aero_orb_ends_above_the_icon() {
        let p = Palette::for_theme(ThemeKind::VistaAero);
        let ctx = egui::Context::default();
        let mut lowest = f32::NEG_INFINITY;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_glass_orb(ui.painter(), Pos2::new(50.0, 50.0), 14.0, p.surface3, p.glass.unwrap(), 0.0);
            ctx.graphics(|gr| {
                for entry in gr.get(ui.layer_id()).unwrap().all_entries() {
                    let Shape::Mesh(mesh) = &entry.shape else { continue };
                    let light = mesh.vertices.iter().rposition(|v| v.color != Color32::TRANSPARENT).unwrap();
                    let ends = mesh.vertices[light..].iter().map(|v| v.pos.y);
                    lowest = ends.fold(lowest, f32::max);
                }
            });
        });
        out.textures_delta.clear();
        assert!((38.0..=45.5).contains(&lowest), "the light reaches {lowest}, the stop square starts at 45");
    }

    #[test]
    fn glass_orb_mesh_is_valid_and_compact() {
        for kind in [ThemeKind::VistaAero, ThemeKind::LiquidGlass] {
            let p = Palette::for_theme(kind);
            let g = p.glass.expect("glass material");
            let ctx = egui::Context::default();
            let mut shapes = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_glass_orb(ui.painter(), Pos2::new(50.0, 50.0), 15.0, p.accent, g, 0.5);
                shapes = ui.ctx().graphics(|gr| {
                    gr.get(ui.layer_id())
                        .map(|l| l.all_entries().map(|s| s.shape.clone()).collect())
                        .unwrap_or_default()
                });
            });
            out.textures_delta.clear();
            let mesh = shapes
                .iter()
                .find_map(|s| match s {
                    Shape::Mesh(m) => Some(m),
                    _ => None,
                })
                .expect("orb emits a mesh");
            assert!(mesh.is_valid(), "{kind:?}");
            assert!(mesh.vertices.len() <= 36, "{kind:?} orb vertices: {}", mesh.vertices.len());
        }
    }

    #[test]
    fn backdrop_mesh_cache_hits_on_identical_key_and_invalidates_on_each_key_input() {
        let vista = GlassMaterial::vista_aero();
        let liquid = GlassMaterial::liquid_glass();
        let r1 = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
        let r2 = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));

        let m1 = cached_backdrop_mesh(r1, vista);
        let m1_again = cached_backdrop_mesh(r1, vista);
        assert!(Arc::ptr_eq(&m1, &m1_again), "identical (rect, material) must reuse Arc<Mesh>");

        // Changing rect invalidates cache and matches fresh build.
        let m2 = cached_backdrop_mesh(r2, vista);
        assert!(!Arc::ptr_eq(&m1, &m2));
        assert_eq!(*m2, build_backdrop_mesh(r2, vista, 20, 12));

        // Switching Vista Aero -> macOS Liquid Glass invalidates cache and produces distinct mesh.
        let m3 = cached_backdrop_mesh(r2, liquid);
        assert!(!Arc::ptr_eq(&m2, &m3));
        assert_eq!(*m3, build_backdrop_mesh(r2, liquid, 20, 12));
        assert_ne!(*m2, *m3, "Vista Aero and Liquid Glass backdrops must differ");

        // Changing material tint invalidates cache and matches fresh build.
        let mut g2 = liquid;
        g2.aurora_teal = Color32::from_rgb(0x40, 0x20, 0x90);
        let m4 = cached_backdrop_mesh(r2, g2);
        assert!(!Arc::ptr_eq(&m3, &m4));
        assert_eq!(*m4, build_backdrop_mesh(r2, g2, 20, 12));
    }

    #[test]
    fn text_is_readable_on_every_part_of_the_backdrop() {
        use crate::theme::ThemeKind;
        let steps = || (0..=40u8).map(|i| f32::from(i) / 40.0);
        for theme in [ThemeKind::VistaAero, ThemeKind::LiquidGlass] {
            let p = Palette::for_theme(theme);
            let g = p.glass.expect("the material of the theme");
            let text = [
                p.foreground, p.foreground_muted, p.foreground_extra_muted, p.accent_bright,
                p.status_success, p.status_warning, p.status_danger, p.status_merged,
                p.diff_add_text, p.diff_del_text,
            ];
            for (u, v) in steps().flat_map(|u| steps().map(move |v| (u, v))) {
                let under = aurora_sample(u, v, g);
                for color in text {
                    let ratio = crate::theme::contrast(color, under);
                    assert!(ratio >= 4.5, "{theme:?}: {color:?} on {under:?} at {u}, {v}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn zen_glass_and_mesh_shaders_validate() {
        use wgpu::naga::{front::wgsl, valid::{Capabilities, ValidationFlags, Validator}};

        for shader in [include_str!("glass.wgsl"), include_str!("../../vendor/egui-wgpu/src/egui.wgsl")] {
            let module = wgsl::parse_str(shader).unwrap();
            Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module).unwrap();
        }
    }

    #[test]
    fn zen_glass_fades_without_baking_the_backdrop_again() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        for glass in [GlassMaterial::liquid_glass(), GlassMaterial::vista_aero()] {
            let uniforms = [0.0, 0.25, 0.5, 1.0].map(|amount| {
                crate::motion::set_desaturation(amount);
                let uniforms = make_uniforms(screen, glass, None, None, false, false);
                assert_eq!(uniforms.metrics[2], amount);
                uniforms
            });
            crate::motion::set_desaturation(0.0);
            let keys = uniforms.map(|uniforms| BackdropKey::from([800, 600], &uniforms));
            assert!(keys.iter().all(|key| *key == keys[0]));
        }
    }

    #[test]
    fn aurora_sample_produces_distinct_non_flat_colors_for_both_glass_styles() {
        let vista = GlassMaterial::vista_aero();
        let liquid = GlassMaterial::liquid_glass();
        for g in [vista, liquid] {
            let c_tl = aurora_sample(0.1, 0.1, g);
            let c_mid = aurora_sample(0.45, 0.25, g);
            let c_br = aurora_sample(0.9, 0.9, g);
            assert_ne!(c_tl, c_br, "{:?}", g.kind);
            assert_ne!(c_mid, c_br, "{:?}", g.kind);
            assert_eq!(c_tl.a(), 255);
        }
        // Vista Aero is dark ocean/emerald while macOS Liquid Glass is luminous daylight mist.
        let v_mid = aurora_sample(0.5, 0.5, vista);
        let l_mid = aurora_sample(0.5, 0.5, liquid);
        assert!(v_mid.r() < 80 && v_mid.b() < 120, "Vista Aero should stay deep sapphire: {v_mid:?}");
        assert!(l_mid.r() > 180 && l_mid.g() > 190 && l_mid.b() > 210, "Liquid Glass should stay luminous: {l_mid:?}");
    }

    #[test]
    fn cached_backdrop_matches_analytical_shader_pixels() {
        use crate::ui::shader::offscreen;
        let Some(render) = offscreen::render_state() else { return };
        let size = Vec2::new(320.0, 200.0);
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let format = render.target_format;
        for material in [GlassMaterial::vista_aero(), GlassMaterial::liquid_glass()] {
            for pointer in [None, Some(Pos2::new(140.0, 90.0))] {
                let uniforms = make_uniforms(screen, material, None, pointer, true, format.is_srgb());
                let draw = |slot: usize| {
                    let ctx = egui::Context::default();
                    let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                    let out = ctx.run_ui(input, |ui| {
                        let cb = GlassCallback { format, slot, uniforms };
                        ui.painter().add(egui_wgpu::Callback::new_paint_callback(screen, cb));
                    });
                    offscreen::pixels(&ctx, &render, out, size, wgpu::Color::BLACK)
                };
                // Slot 0 uses `cached_pipeline` (pre-baked Rgba8Unorm); slot 1 with card.z <= 0
                // runs the analytical `pipeline` directly on the full viewport.
                let cached = draw(0);
                let analytical = draw(1);
                let max_diff = cached
                    .iter()
                    .zip(&analytical)
                    .map(|(&a, &b)| a.abs_diff(b))
                    .max()
                    .unwrap_or(0);
                let limit = if pointer.is_some() { 1 } else { 0 };
                assert!(
                    max_diff <= limit,
                    "{:?} pointer={pointer:?}: max channel diff {max_diff} > {limit}",
                    material.kind
                );
            }
        }
    }

    #[test]
    fn both_glass_themes_settle_with_zero_idle_repaints() {
        for kind in [ThemeKind::VistaAero, ThemeKind::LiquidGlass] {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            state.config.show_cpu_use = false;
            state.frame_stats.show_hud = false;
            for entry in state.agents.values_mut() {
                entry.snapshot.status = "idle".into();
            }
            state.set_theme(&ctx, kind);
            let mut delay = std::time::Duration::ZERO;
            let mut mesh_count = 0usize;
            // Run past the 0.34 s theme-switch aperture curtain (clamped at 25 ms/frame).
            for step in 0..32 {
                let input = egui::RawInput {
                    time: Some(step as f64 * 0.025),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, &mut state));
                out.textures_delta.clear();
                mesh_count = out.shapes.iter().filter(|s| matches!(s.shape, Shape::Mesh(_))).count();
                delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            }
            assert!(mesh_count > 0, "{kind:?} must emit glass meshes");
            assert!(
                delay >= std::time::Duration::from_secs(1),
                "idle {kind:?} must not burn CPU/GPU with continuous repaints: {delay:?}"
            );
        }
    }
}
