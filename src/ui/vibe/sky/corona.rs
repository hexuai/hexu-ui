//! The corona behind the record, rendered by the desktop wgpu backend.

use super::Scene;
use eframe::{egui_wgpu, wgpu};
use egui::{Id, Painter};
use std::sync::{Arc, OnceLock};

pub fn set_target_format(ctx: &egui::Context, format: wgpu::TextureFormat) {
    ctx.data_mut(|data| data.insert_temp(Id::unique("vibe_target"), format));
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

struct Corona {
    ctx: egui::Context,
    format: wgpu::TextureFormat,
    /// 9 vec4f values matching `Params` in `corona.wgsl`.
    params: [f32; 36],
    /// Conservative vertical range in logical points where `abs(p.y) < 1.1` can hold.
    band_y: [f32; 2],
    /// Conservative interior square in logical points guaranteed to discard (`r2 < 0.992016`),
    /// skipping rasterization over the vinyl record interior.
    hole: Option<[f32; 4]>,
}

pub(super) fn paint(painter: &Painter, scene: &Scene) {
    let Some(format) = painter.ctx().data(|d| d.get_temp::<wgpu::TextureFormat>(Id::unique("vibe_target"))) else {
        return;
    };
    let rect = painter.clip_rect();
    let radius = scene.record.radius;
    let span = rect.size() / radius;
    let center = (scene.record.center - rect.min) / radius;
    let [r, g, b, _] = scene.near.to_normalized_gamma_f32();
    let [x, y, z, _] = scene.far.to_normalized_gamma_f32();
    let focus = (scene.lens.focus - scene.record.center) / radius;

    let t = scene.time;
    let spin = scene.travel;
    let energy = scene.energy;
    let burst = scene.burst;

    // Frame-constant trig/vectors hoisted out of the fragment shader.
    let a_angle = -spin * 0.34 - t * 0.09;
    let ray_angle = 0.24 - 0.13 * (t * 0.23).sin();
    let width = span.x * 0.5;
    let h_radius = ((width - 1.0) * 0.36).clamp(0.18, 0.54);
    let h_cx = width * 0.87 + 0.12 * (0.12 * t).sin();
    let h_cy = -0.69 + 0.13 * (t * 0.16).cos();
    let sx = -0.85f32;
    let sy = 0.43 + 0.24 * (0.21 * t).sin();
    let s_inv = 1.0 / (sx * sx + sy * sy).sqrt();
    let power = smoothstep(0.0, 0.09, burst) * (1.0 - smoothstep(0.32, 0.94, burst));
    let hot_r = r + (1.0 - r) * 0.55;
    let hot_g = g + (0.9 - g) * 0.55;
    let hot_b = b + (0.74 - b) * 0.55;

    let params = [
        span.x,
        span.y,
        center.x,
        center.y,
        t,
        spin,
        energy,
        burst,
        r,
        g,
        b,
        f32::from(scene.record.dark),
        x,
        y,
        z,
        f32::from(format.is_srgb()),
        focus.x,
        focus.y,
        scene.lens.strength,
        radius * radius,
        a_angle.cos(),
        a_angle.sin(),
        ray_angle.cos(),
        ray_angle.sin(),
        h_cx,
        h_cy,
        1.0 / h_radius,
        power,
        sx * s_inv,
        sy * s_inv,
        0.74 + energy * 0.6,
        burst * (1.2 + 1.6 * burst),
        hot_r,
        hot_g,
        hot_b,
        0.014 + 0.074 * burst,
    ];

    // Conservative vertical band in points: corona fades out at |p.y| >= 1.1; when lens is active
    // it only perturbs pixels within sqrt(25600) = 160 points of lens.focus.
    let mut min_y = scene.record.center.y - 1.1 * radius - 1.0;
    let mut max_y = scene.record.center.y + 1.1 * radius + 1.0;
    if scene.lens.strength.abs() > 0.0 {
        min_y = min_y.min(scene.lens.focus.y - 161.0);
        max_y = max_y.max(scene.lens.focus.y + 161.0);
    }

    // Inscribed square inside the `r2 < 0.992016` discard disc (`half = radius * 0.996 / sqrt(2) - 2`).
    // When lens perturbation is active, omit the hole if the lens radius (160 pt) can touch the square.
    let hole_half = radius * 0.70 - 2.0;
    let hole = if hole_half > 16.0 {
        let [cx, cy] = [scene.record.center.x, scene.record.center.y];
        let lens_touches = scene.lens.strength.abs() > 0.0 && {
            let dx = (scene.lens.focus.x - cx).abs() - hole_half;
            let dy = (scene.lens.focus.y - cy).abs() - hole_half;
            let d = dx.max(0.0).hypot(dy.max(0.0));
            d < 162.0
        };
        (!lens_touches).then_some([cx - hole_half, cy - hole_half, cx + hole_half, cy + hole_half])
    } else {
        None
    };

    painter.add(egui_wgpu::Callback::new_paint_callback(
        rect,
        Corona { ctx: painter.ctx().clone(), format, params, band_y: [min_y, max_y], hole },
    ));
}

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    binding: wgpu::BindGroup,
}

impl Pipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("corona.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Vibe corona"),
            layout: None,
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
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Vibe parameters"),
            size: size_of::<[f32; 36]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        Self { pipeline, uniform, binding }
    }

    /// Drivers take several milliseconds to compile the shader, so a thread does it. The corona is
    /// missing until then.
    fn start(device: &wgpu::Device, format: wgpu::TextureFormat, ctx: &egui::Context) -> Arc<OnceLock<Self>> {
        let slot = Arc::new(OnceLock::new());
        let (device, ctx, filled) = (device.clone(), ctx.clone(), Arc::clone(&slot));
        let build = move || {
            filled.get_or_init(|| Self::new(&device, format));
            ctx.request_repaint();
        };
        if let Err(error) = std::thread::Builder::new().name("vibe-corona".into()).spawn(build) {
            log::warn!("no thread for the corona of Vibe Mode: {error}");
        }
        slot
    }
}

impl egui_wgpu::CallbackTrait for Corona {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &egui_wgpu::ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let slot = resources
            .entry::<Arc<OnceLock<Pipeline>>>()
            .or_insert_with(|| Pipeline::start(device, self.format, &self.ctx));
        if let Some(gpu) = slot.get() {
            queue.write_buffer(&gpu.uniform, 0, self.params.map(f32::to_ne_bytes).as_flattened());
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(gpu) = resources.get::<Arc<OnceLock<Pipeline>>>().and_then(|slot| slot.get()) {
            let clip = info.clip_rect_in_pixels();
            let scale = info.pixels_per_point;
            let [screen_w, screen_h] = info.screen_size_px;
            let band_top = (self.band_y[0] * scale).floor().clamp(0.0, screen_h as f32) as u32;
            let band_bot = (self.band_y[1] * scale).ceil().clamp(0.0, screen_h as f32) as u32;
            let left = clip.left_px as u32;
            let right = ((clip.left_px + clip.width_px) as u32).min(screen_w);
            let top = (clip.top_px as u32).max(band_top);
            let bot = ((clip.top_px + clip.height_px) as u32).min(band_bot);
            if bot <= top || right <= left {
                return;
            }
            pass.set_pipeline(&gpu.pipeline);
            pass.set_bind_group(0, &gpu.binding, &[]);
            if let Some([hx0, hy0, hx1, hy1]) = self.hole {
                let x0 = ((hx0 * scale).ceil() as u32).clamp(left, right);
                let x1 = ((hx1 * scale).floor() as u32).clamp(x0, right);
                let y0 = ((hy0 * scale).ceil() as u32).clamp(top, bot);
                let y1 = ((hy1 * scale).floor() as u32).clamp(y0, bot);
                if x1 > x0 && y1 > y0 {
                    for [l, t, r, b] in [
                        [left, top, right, y0],
                        [left, y1, right, bot],
                        [left, y0, x0, y1],
                        [x1, y0, right, y1],
                    ] {
                        if r > l && b > t {
                            pass.set_scissor_rect(l, t, r - l, b - t);
                            pass.draw(0..3, 0..1);
                        }
                    }
                    return;
                }
            }
            pass.set_scissor_rect(left, top, right - left, bot - top);
            pass.draw(0..3, 0..1);
        }
    }
}
