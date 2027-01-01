//! What the shaders share that draw with the textures, the colors and the blending of egui's renderer.

use eframe::egui_wgpu::RenderState;
use eframe::wgpu;

/// A shader that follows `egui.wgsl`, whose fragment shaders it uses. The first two groups of bindings are
/// those of egui's renderer. The third has the numbers of a frame, which only the vertex shader reads.
pub struct Shader {
    label: &'static str,
    render: RenderState,
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    numbers: wgpu::BindGroupLayout,
    /// The bytes of the numbers.
    size: u64,
}

impl Shader {
    /// `None` for OpenGL, which may not have all that the shaders use.
    pub fn new(render: &RenderState, label: &'static str, code: &str, size: usize) -> Option<Self> {
        if render.adapter.get_info().backend == wgpu::Backend::Gl {
            return None;
        }
        let device = &render.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl([include_str!("../../vendor/egui-wgpu/src/egui.wgsl"), code].concat().into()),
        });
        let uniform = |size| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        };
        let group = |entries: &[(wgpu::ShaderStages, wgpu::BindingType)]| {
            let entries: Vec<_> = (0..)
                .zip(entries)
                .map(|(binding, &(visibility, ty))| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None })
                .collect();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries })
        };
        let texture = wgpu::BindingType::Texture {
            multisampled: false,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
        };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let (vertex, fragment) = (wgpu::ShaderStages::VERTEX, wgpu::ShaderStages::FRAGMENT);
        let size = size as u64;
        let numbers = group(&[(vertex, uniform(size))]);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&group(&[(vertex | fragment, uniform(24))])),
                Some(&group(&[(fragment, texture), (fragment, sampler), (fragment, uniform(16))])),
                Some(&numbers),
            ],
            immediate_size: 0,
        });
        Some(Self { label, render: render.clone(), module, layout, numbers, size })
    }

    pub fn pipeline(&self, entry: &str, buffers: &[Option<wgpu::VertexBufferLayout>]) -> wgpu::RenderPipeline {
        let format = self.render.target_format;
        self.pipeline_with_fragment(
            entry,
            if format.is_srgb() { "fs_main_linear_framebuffer" } else { "fs_main_gamma_framebuffer" },
            buffers,
        )
    }

    /// Fast color-only pipeline (`fs_main_gamma_fast` on hardware GPUs, `fs_main_gamma_sw` on
    /// software rasterizers to discard transparent empty texels) for non-sRGB targets when
    /// greyscale is off.
    pub fn fast_pipeline(&self, entry: &str, buffers: &[Option<wgpu::VertexBufferLayout>]) -> Option<wgpu::RenderPipeline> {
        let format = self.render.target_format;
        let is_sw = self.render.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let frag = if is_sw { "fs_main_gamma_sw" } else { "fs_main_gamma_fast" };
        (!format.is_srgb()).then(|| self.pipeline_with_fragment(entry, frag, buffers))
    }

    fn pipeline_with_fragment(
        &self,
        entry: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
    ) -> wgpu::RenderPipeline {
        let format = self.render.target_format;
        self.render.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(self.label),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some(entry),
                buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent::OVER,
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Room for the numbers of a frame, and what binds it.
    pub fn numbers(&self) -> (wgpu::Buffer, wgpu::BindGroup) {
        let numbers = buffer(&self.render.device, self.label, self.size, wgpu::BufferUsages::UNIFORM);
        let binding = self.render.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(self.label),
            layout: &self.numbers,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: numbers.as_entire_binding() }],
        });
        (numbers, binding)
    }

    /// `bytes` must be a multiple of four.
    pub fn filled(&self, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let buffer = buffer(&self.render.device, self.label, bytes.len() as u64, usage);
        self.render.queue.write_buffer(&buffer, 0, bytes);
        buffer
    }
}

pub fn buffer(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Pictures without a window.
#[cfg(test)]
pub mod offscreen {
    use super::*;
    use eframe::egui_wgpu;
    use egui::Vec2;
    use std::sync::{Arc, RwLock};

    /// The renderers of all tests take out one share of the colour.
    pub static SHADES: RwLock<()> = RwLock::new(());

    /// A GPU of this computer, or its software driver, with the renderer that windows have.
    pub fn render_state() -> Option<RenderState> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(descriptor);
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let adapter = runtime.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok();
        let Some(adapter) = adapter else {
            // CI installs a software driver for Vulkan.
            assert!(std::env::var_os("CI").is_none(), "no driver for Vulkan");
            eprintln!("did not run: no driver for Vulkan");
            return None;
        };
        let (device, queue) = runtime.block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let target_format = wgpu::TextureFormat::Rgba8Unorm;
        let renderer = egui_wgpu::Renderer::new(&device, target_format, egui_wgpu::RendererOptions::default());
        let renderer = Arc::new(egui::mutex::RwLock::new(renderer));
        Some(RenderState { adapter, available_adapters: Vec::new(), instance, device, queue, target_format, renderer })
    }

    /// The pixels of a frame over `ground`.
    pub fn pixels(ctx: &egui::Context, render: &RenderState, out: egui::FullOutput, size: Vec2, ground: wgpu::Color) -> Vec<u8> {
        let _shades = SHADES.read().unwrap_or_else(|e| e.into_inner());
        drawn(ctx, render, out, size, ground)
    }

    /// The pixels of a frame that has lost `share` of its colour, as on the way to Zen Mode.
    pub fn pixels_in_zen(ctx: &egui::Context, render: &RenderState, out: egui::FullOutput, size: Vec2, share: f32) -> Vec<u8> {
        let _shades = SHADES.write().unwrap_or_else(|e| e.into_inner());
        egui_wgpu::set_greyscale(share);
        let pixels = drawn(ctx, render, out, size, wgpu::Color::BLACK);
        egui_wgpu::set_greyscale(0.0);
        pixels
    }

    fn drawn(ctx: &egui::Context, render: &RenderState, mut out: egui::FullOutput, size: Vec2, ground: wgpu::Color) -> Vec<u8> {
        let RenderState { device, queue, renderer, .. } = render;
        let mut renderer = renderer.write();
        for (id, deltas) in out.textures_delta.set.drain() {
            for delta in deltas {
                renderer.update_texture(device, queue, id, &delta);
            }
        }
        let jobs = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        let [width, height] = [size.x as u32, size.y as u32];
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: out.pixels_per_point };
        let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: render.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let extra = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        let view = target.create_view(&Default::default());
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(ground), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, &jobs, &screen);
        drop(pass);
        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let pixels = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &pixels, layout }, extent);
        queue.submit(extra.into_iter().chain([encoder.finish()]));
        for id in out.textures_delta.free.drain() {
            renderer.free_texture(&id);
        }
        pixels.slice(..).map_async(wgpu::MapMode::Read, |done| done.expect("the picture"));
        device.poll(wgpu::PollType::wait_indefinitely()).expect("the GPU");
        let bytes = pixels.slice(..).get_mapped_range().expect("the picture");
        bytes.chunks_exact(row as usize).flat_map(|line| &line[..width as usize * 4]).copied().collect()
    }

    /// Compares two pictures, prints how far they are apart and saves both in the folder `HEXU_UI_SHOTS`.
    /// Returns the mean difference and how many values are off by more than 3.
    pub fn compare(name: &str, ours: &[u8], theirs: &[u8], size: Vec2) -> (f64, usize) {
        let far = ours.iter().zip(theirs).map(|(a, b)| a.abs_diff(*b));
        let (most, sum) = far.clone().fold((0, 0_u64), |(most, sum), n| (most.max(n), sum + u64::from(n)));
        let off = far.filter(|n| *n > 3).count();
        let mean = sum as f64 / ours.len() as f64;
        eprintln!("{name}: mean {mean:.4}, most {most}, {off} of {} values are off by more than 3", ours.len());
        if let Some(folder) = std::env::var_os("HEXU_UI_SHOTS") {
            for (kind, pixels) in [("ours", ours), ("theirs", theirs)] {
                let path = std::path::Path::new(&folder).join(format!("{name}-{kind}.png"));
                image::save_buffer(path, pixels, size.x as u32, size.y as u32, image::ColorType::Rgba8).unwrap();
            }
        }
        (mean, off)
    }
}
