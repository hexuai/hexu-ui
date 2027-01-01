use eframe::{egui_wgpu, wgpu};
use std::sync::Arc;

use super::SIZE;

pub(super) struct Gpu {
    render: egui_wgpu::RenderState,
    target: wgpu::TextureView,
    timestamps: Option<Timestamps>,
}

struct Timestamps {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
}

impl Gpu {
    pub(super) fn new() -> Self {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(descriptor);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let adapter = runtime
            .block_on(instance.request_adapter(&Default::default()))
            .expect("offscreen GPU adapter");
        let required_features = adapter.features() & wgpu::Features::TIMESTAMP_QUERY;
        let (device, queue) = runtime
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            }))
            .expect("offscreen GPU device");
        let target_format = wgpu::TextureFormat::Rgba8Unorm;
        let target = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("interaction benchmark target"),
                size: wgpu::Extent3d {
                    width: SIZE[0],
                    height: SIZE[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let timestamps = required_features
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| {
                use wgpu::BufferUsages as Usage;
                let buffer = |usage| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: None,
                        size: 16,
                        usage,
                        mapped_at_creation: false,
                    })
                };
                Timestamps {
                    queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                        label: None,
                        ty: wgpu::QueryType::Timestamp,
                        count: 2,
                    }),
                    resolve: buffer(Usage::QUERY_RESOLVE | Usage::COPY_SRC),
                    read: buffer(Usage::MAP_READ | Usage::COPY_DST),
                }
            });
        let mut renderer = egui_wgpu::Renderer::new(&device, target_format, Default::default());
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            renderer.set_software_rasterizer(true);
        }
        let render = egui_wgpu::RenderState {
            adapter,
            available_adapters: Vec::new(),
            instance,
            device,
            queue,
            target_format,
            renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
        };
        Self {
            render,
            target,
            timestamps,
        }
    }

    pub(super) fn adapter(&self) -> wgpu::AdapterInfo {
        self.render.adapter.get_info()
    }

    pub(super) fn attach(&self, ctx: &egui::Context) {
        crate::pane::use_gpu(Some(self.render.clone()));
        crate::ui::glass::set_target_format(ctx, self.render.target_format);
        crate::ui::vibe::set_target_format(ctx, self.render.target_format);
    }

    pub(super) fn submit(
        &self,
        jobs: &[egui::ClippedPrimitive],
        textures: &egui::TexturesDelta,
        scale: f32,
        measured: bool,
    ) {
        let render = &self.render;
        let mut renderer = render.renderer.write();
        for (id, deltas) in &textures.set {
            for delta in deltas {
                renderer.update_texture(&render.device, &render.queue, *id, delta);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: SIZE,
            pixels_per_point: scale,
        };
        let mut encoder = render.device.create_command_encoder(&Default::default());
        let extra =
            renderer.update_buffers(&render.device, &render.queue, &mut encoder, jobs, &screen);
        let timestamps = self.timestamps.as_ref().filter(|_| measured);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    timestamp_writes: timestamps.map(|t| wgpu::RenderPassTimestampWrites {
                        query_set: &t.queries,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    }),
                    ..Default::default()
                })
                .forget_lifetime();
            renderer.render(&mut pass, jobs, &screen);
        }
        if let Some(t) = timestamps {
            encoder.resolve_query_set(&t.queries, 0..2, &t.resolve, 0);
            encoder.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        render
            .queue
            .submit(extra.into_iter().chain([encoder.finish()]));
    }

    pub(super) fn finish(&self, mut textures: egui::TexturesDelta, measured: bool) -> Option<f64> {
        let timestamps = self.timestamps.as_ref().filter(|_| measured);
        if let Some(t) = timestamps {
            t.read
                .slice(..)
                .map_async(wgpu::MapMode::Read, |done| done.expect("render timestamps"));
        }
        self.render
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mut renderer = self.render.renderer.write();
        for id in &textures.free {
            renderer.free_texture(id);
        }
        textures.clear();
        timestamps.map(|t| {
            let bytes = t.read.slice(..).get_mapped_range().unwrap();
            let ticks: &[u64] = bytemuck::cast_slice(&bytes);
            let us = ticks[1].saturating_sub(ticks[0]) as f64
                * f64::from(self.render.queue.get_timestamp_period())
                / 1000.0;
            drop(bytes);
            t.read.unmap();
            us
        })
    }
}
