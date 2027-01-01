use core::{cell::RefCell, num::NonZeroU64, ops::Range};
use std::borrow::Cow;

use ahash::HashMap;
use bytemuck::Zeroable as _;
use epaint::{PaintCallbackInfo, Primitive, Vertex, emath::NumExt as _};

use crate::damage::{self, Notes, Part, Pixels};
use crate::occlude;
use wgpu::util::DeviceExt as _;

// Only implements Send + Sync on wasm32 in order to allow storing wgpu resources on the type map.
#[cfg(not(all(
    target_arch = "wasm32",
    not(feature = "fragile-send-sync-non-atomic-wasm"),
)))]
/// You can use this for storage when implementing [`CallbackTrait`].
pub type CallbackResources = type_map::concurrent::TypeMap;
#[cfg(all(
    target_arch = "wasm32",
    not(feature = "fragile-send-sync-non-atomic-wasm"),
))]
/// You can use this for storage when implementing [`CallbackTrait`].
pub type CallbackResources = type_map::TypeMap;

/// You can use this to do custom [`wgpu`] rendering in an egui app.
///
/// Implement [`CallbackTrait`] and call [`Callback::new_paint_callback`].
///
/// This can be turned into a [`epaint::PaintCallback`] and [`epaint::Shape`].
pub struct Callback(Box<dyn CallbackTrait>);

impl Callback {
    /// Creates a new [`epaint::PaintCallback`] from a callback trait instance.
    pub fn new_paint_callback(
        rect: epaint::emath::Rect,
        callback: impl CallbackTrait + 'static,
    ) -> epaint::PaintCallback {
        epaint::PaintCallback {
            rect,
            callback: std::sync::Arc::new(Self(Box::new(callback))),
        }
    }
}

/// A callback trait that can be used to compose an [`epaint::PaintCallback`] via [`Callback`]
/// for custom WGPU rendering.
///
/// Callbacks in [`Renderer`] are done in three steps:
/// * [`CallbackTrait::prepare`]: called for all registered callbacks before the main egui render pass.
/// * [`CallbackTrait::finish_prepare`]: called for all registered callbacks after all callbacks finished calling prepare.
/// * [`CallbackTrait::paint`]: called for all registered callbacks during the main egui render pass.
///
/// Each callback has access to an instance of [`CallbackResources`] that is stored in the [`Renderer`].
/// This can be used to store wgpu resources that need to be accessed during the [`CallbackTrait::paint`] step.
///
/// The callbacks implementing [`CallbackTrait`] itself must always be Send + Sync, but resources stored in
/// [`Renderer::callback_resources`] are not required to implement Send + Sync when building for wasm.
/// (this is because wgpu stores references to the JS heap in most of its resources which can not be shared with other threads).
///
///
/// # Command submission
///
/// ## Command Encoder
///
/// The passed-in [`wgpu::CommandEncoder`] is egui's and can be used directly to register
/// wgpu commands for simple use cases.
/// This allows reusing the same [`wgpu::CommandEncoder`] for all callbacks and egui
/// rendering itself.
///
/// ## Command Buffers
///
/// For more complicated use cases, one can also return a list of arbitrary
/// [`wgpu::CommandBuffer`]s and have complete control over how they get created and fed.
/// In particular, this gives an opportunity to parallelize command registration and
/// prevents a faulty callback from poisoning the main wgpu pipeline.
///
/// When using eframe, the main egui command buffer, as well as all user-defined
/// command buffers returned by this function, are guaranteed to all be submitted
/// at once in a single call.
///
/// Command Buffers returned by [`CallbackTrait::finish_prepare`] will always be issued *after*
/// those returned by [`CallbackTrait::prepare`].
/// Order within command buffers returned by [`CallbackTrait::prepare`] is dependent
/// on the order the respective [`epaint::Shape::Callback`]s were submitted in.
///
/// # Example
///
/// See the [`custom3d_wgpu`](https://github.com/emilk/egui/blob/main/crates/egui_demo_app/src/apps/custom3d_wgpu.rs) demo source for a detailed usage example.
pub trait CallbackTrait: Send + Sync {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        Vec::new()
    }

    /// Called after all [`CallbackTrait::prepare`] calls are done.
    fn finish_prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        Vec::new()
    }

    /// Called after all [`CallbackTrait::finish_prepare`] calls are done.
    ///
    /// It is given access to the [`wgpu::RenderPass`] so that it can issue draw commands
    /// into the same [`wgpu::RenderPass`] that is used for all other egui elements.
    fn paint(
        &self,
        info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    );

    /// Notes what [`Self::paint`] draws. `false` when it cannot tell, and then the whole frame is drawn.
    ///
    /// Two callbacks that note the same draw the same. One that notes something may be painted
    /// several times for a frame, cut off at another `clip_rect` each time.
    fn note(&self, _info: &PaintCallbackInfo, _notes: &mut Notes<'_>) -> bool {
        false
    }

    /// True when this callback draws exclusively through egui's pipelines (via [`Self::paint_in_egui`])
    /// and does not sample or mutate external render-pass state.
    fn keeps_egui_pipeline(&self) -> bool {
        false
    }

    /// Appends conservative opaque pixel occluder rectangles emitted by this callback within
    /// `info.clip_rect`. Only consulted when [`Self::keeps_egui_pipeline`] returns `true`.
    fn occluders(&self, _info: &PaintCallbackInfo, _out: &mut Vec<Pixels>) {}

    /// Paints into the shared egui render pass while reusing pipeline, bind-group, viewport,
    /// scissor, and back-to-front occlusion state across draws.
    fn paint_in_egui(
        &self,
        info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
        state: &mut EguiPass<'_>,
    ) {
        self.paint(info, render_pass, callback_resources);
        state.reset_all();
    }
}

/// Which pipeline is currently bound on the active [`wgpu::RenderPass`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePipeline {
    None,
    Textured,
    SolidSw,
    Clear,
}

/// Shared render-pass state passed to [`CallbackTrait::paint_in_egui`] so retained geometry
/// callbacks share pipeline, uniform bind-group, texture bind-group, viewport, scissor, and
/// back-to-front occlusion state with ordinary egui meshes.
pub struct EguiPass<'a> {
    textured: &'a wgpu::RenderPipeline,
    solid_sw: Option<&'a wgpu::RenderPipeline>,
    uniform_bind_group: &'a wgpu::BindGroup,
    size_in_pixels: [u32; 2],
    pipeline: ActivePipeline,
    uniform_bound: bool,
    viewport_default: bool,
    scissor: Option<[u32; 4]>,
    bind_group_1: Option<epaint::TextureId>,
    /// 0 = unbound, 1 = renderer's dynamic buffer, otherwise pointer identity of an external chunk.
    bound_buffers: usize,
    occluders: &'a [Pixels],
}

impl<'a> EguiPass<'a> {
    /// True when the active adapter is a CPU software rasterizer and the opaque solid pipeline is
    /// available (color mode, non-greyscale).
    #[inline]
    pub fn is_software_rasterizer(&self) -> bool {
        self.solid_sw.is_some()
    }

    /// Ensures the active textured egui pipeline and group-0 uniform bind group are bound.
    #[inline]
    pub fn ensure_textured(&mut self, pass: &mut wgpu::RenderPass<'static>) {
        if self.pipeline != ActivePipeline::Textured {
            pass.set_pipeline(self.textured);
            self.pipeline = ActivePipeline::Textured;
        }
        if !self.uniform_bound {
            pass.set_bind_group(0, self.uniform_bind_group, &[]);
            self.uniform_bound = true;
        }
    }

    /// Ensures the software-rasterizer flat-opaque solid pipeline (`blend: None`, no texture
    /// sampling) is bound. Falls back to [`Self::ensure_textured`] on hardware GPUs or greyscale.
    #[inline]
    pub fn ensure_solid_sw(&mut self, pass: &mut wgpu::RenderPass<'static>) {
        if let Some(solid) = self.solid_sw {
            if self.pipeline != ActivePipeline::SolidSw {
                pass.set_pipeline(solid);
                self.pipeline = ActivePipeline::SolidSw;
            }
            if !self.uniform_bound {
                pass.set_bind_group(0, self.uniform_bind_group, &[]);
                self.uniform_bound = true;
            }
        } else {
            self.ensure_textured(pass);
        }
    }

    /// Sets the render-pass viewport, skipping redundant default full-screen viewport calls.
    #[inline]
    pub fn set_viewport(&mut self, pass: &mut wgpu::RenderPass<'static>, x: f32, y: f32) {
        let is_default = x == 0.0 && y == 0.0;
        if is_default && self.viewport_default {
            return;
        }
        pass.set_viewport(
            x,
            y,
            self.size_in_pixels[0] as f32,
            self.size_in_pixels[1] as f32,
            0.0,
            1.0,
        );
        self.viewport_default = is_default;
    }

    /// Sets the scissor rect if it differs from the currently active scissor rect.
    #[inline]
    pub fn set_scissor(&mut self, pass: &mut wgpu::RenderPass<'static>, rect: [u32; 4]) {
        if self.scissor != Some(rect) {
            self.scissor = Some(rect);
            pass.set_scissor_rect(rect[0], rect[1], rect[2], rect[3]);
        }
    }

    /// Binds texture bind-group 1 only when `tex_id` differs from the currently bound texture.
    #[inline]
    pub fn set_bind_group_1(
        &mut self,
        pass: &mut wgpu::RenderPass<'static>,
        tex_id: epaint::TextureId,
        group: &wgpu::BindGroup,
    ) {
        if self.bind_group_1 != Some(tex_id) {
            pass.set_bind_group(1, group, &[]);
            self.bind_group_1 = Some(tex_id);
        }
    }

    /// Marks the renderer's shared dynamic vertex/index buffer as unbound because the callback
    /// bound its own vertex/index buffers.
    #[inline]
    pub fn invalidate_buffers(&mut self) {
        self.bound_buffers = 0;
    }

    /// Returns `true` if `id` is not yet the currently bound vertex/index buffer pair, and marks
    /// it as bound. Use `id >= 2` (for example a buffer-pool pointer address).
    #[inline]
    pub fn bind_buffers(&mut self, id: usize) -> bool {
        if self.bound_buffers == id {
            false
        } else {
            self.bound_buffers = id;
            true
        }
    }

    /// Opaque pixel rectangles drawn *after* the current primitive (within the same barrier).
    #[inline]
    pub fn occluders(&self) -> &[Pixels] {
        self.occluders
    }

    /// Resets all tracked state after an arbitrary external callback.
    #[inline]
    pub fn reset_all(&mut self) {
        self.pipeline = ActivePipeline::None;
        self.uniform_bound = false;
        self.viewport_default = false;
        self.scissor = None;
        self.bind_group_1 = None;
        self.bound_buffers = 0;
    }
}

/// Per-frame reusable scratch buffers for [`Renderer::render_in`], stored thread-locally so
/// [`Renderer`] remains `Send + Sync` with zero per-frame allocations.
#[derive(Default)]
struct RenderScratch {
    /// Active occluders accumulated in reverse pass, flattened.
    occluders: Vec<Pixels>,
    /// Range in `occluders` visible *above* each paint job `i`.
    job_occ_ranges: Vec<Range<usize>>,
    /// Temporary active occluder set during the reverse scan.
    active: Vec<Pixels>,
    /// Temporary occluders emitted by a single callback during the reverse scan.
    cb_occs: Vec<Pixels>,
    /// Disjoint scissor strips for large software-rasterized dynamic meshes.
    strips: Vec<Pixels>,
}

thread_local! {
    static RENDER_SCRATCH: RefCell<RenderScratch> = RefCell::new(RenderScratch::default());
}

/// Information about the screen used for rendering.
#[derive(Clone, Copy)]
pub struct ScreenDescriptor {
    /// Size of the window in physical pixels.
    pub size_in_pixels: [u32; 2],

    /// High-DPI scale factor (pixels per point).
    pub pixels_per_point: f32,
}

impl ScreenDescriptor {
    /// size in "logical" points
    fn screen_size_in_points(&self) -> [f32; 2] {
        [
            self.size_in_pixels[0] as f32 / self.pixels_per_point,
            self.size_in_pixels[1] as f32 / self.pixels_per_point,
        ]
    }
}

static GREYSCALE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Takes this share of the colour, from 0 to 1, out of every mesh from the next frame on, in all windows.
pub fn set_greyscale(amount: f32) {
    GREYSCALE.store(amount.to_bits(), core::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn greyscale() -> f32 {
    f32::from_bits(GREYSCALE.load(core::sync::atomic::Ordering::Relaxed))
}

/// Whether any colour is gone, which the fast fragment shaders do not know.
pub fn is_greyscale() -> bool {
    greyscale() > 0.0
}

/// Uniform buffer used when rendering.
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct UniformBuffer {
    screen_size_in_points: [f32; 2],
    dithering: u32,

    /// 1 to do manual filtering for more predictable kittest snapshot images.
    ///
    /// See also <https://github.com/emilk/egui/issues/5295>.
    predictable_texture_filtering: u32,

    /// The share of the colour that is gone: 1 draws in shades from ink to paper.
    greyscale: f32,
    _padding: u32,
}

pub struct Texture {
    /// The texture may be None if the `TextureId` is just a handle to a user-provided bind-group.
    pub texture: Option<wgpu::Texture>,

    /// Bindgroup for the texture + sampler.
    pub bind_group: wgpu::BindGroup,

    /// Options describing the sampler used in the bind group. This may be None if the `TextureId`
    /// is just a handle to a user-provided bind-group.
    pub options: Option<epaint::textures::TextureOptions>,
}

/// Ways to configure [`Renderer`] during creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RendererOptions {
    /// Set the level of the multisampling anti-aliasing (MSAA).
    ///
    /// Must be a power-of-two. Higher = more smooth 3D.
    ///
    /// A value of `0` or `1` turns it off (default).
    ///
    /// `egui` already performs anti-aliasing via "feathering"
    /// (controlled by [`egui::epaint::TessellationOptions`]),
    /// but if you are embedding 3D in egui you may want to turn on multisampling.
    pub msaa_samples: u32,

    /// What format to use for the depth and stencil buffers,
    /// e.g. [`wgpu::TextureFormat::Depth32FloatStencil8`].
    ///
    /// egui doesn't need depth/stencil, so the default value is `None` (no depth or stancil buffers).
    pub depth_stencil_format: Option<wgpu::TextureFormat>,

    /// Controls whether to apply dithering to minimize banding artifacts.
    ///
    /// Dithering assumes an sRGB output and thus will apply noise to any input value that lies between
    /// two 8bit values after applying the sRGB OETF function, i.e. if it's not a whole 8bit value in "gamma space".
    /// This means that only inputs from texture interpolation and vertex colors should be affected in practice.
    ///
    /// Defaults to true.
    pub dithering: bool,

    /// Perform texture filtering in software?
    ///
    /// This is useful when you want predictable rendering across
    /// different hardware, e.g. for kittest snapshots.
    ///
    /// Default is `false`.
    ///
    /// See also <https://github.com/emilk/egui/issues/5295>.
    pub predictable_texture_filtering: bool,
}

impl RendererOptions {
    /// Set options that produce the most predicatable output.
    ///
    /// Useful for image snapshot tests.
    pub const PREDICTABLE: Self = Self {
        msaa_samples: 1,
        depth_stencil_format: None,
        dithering: false,
        predictable_texture_filtering: true,
    };
}

impl Default for RendererOptions {
    fn default() -> Self {
        Self {
            msaa_samples: 0,
            depth_stencil_format: None,
            dithering: true,
            predictable_texture_filtering: false,
        }
    }
}

struct Fill {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    color: [f32; 4],
}

impl Fill {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, color: [f32; 4]) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("egui_fill"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("fill.wgsl"))),
        });
        // Replaces what is there, as the blend constant is zero. With blending off, RADV on a Radeon RX 7900
        // sometimes drew it over a few pixels of the next draws of the pass.
        let replace = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::Constant,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("egui_fill_pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                entry_point: Some("vs_main"),
                module: &module,
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState { color: replace, alpha: replace }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("egui_fill"),
            contents: bytemuck::bytes_of(&color),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("egui_fill"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        Self { pipeline, uniform, bind_group, color }
    }
}

struct MeshBatch {
    texture_id: epaint::TextureId,
    /// Effective scissor in physical pixels (widened to full screen when all vertices fit in clip).
    eff_clip: Pixels,
    /// Tight visible pixel bounds across all merged meshes in this batch.
    seen: Pixels,
    /// Active occluders strictly after the last mesh merged into this batch.
    occ_range: Range<usize>,
    base_vertex: i32,
    first_index: u32,
    index_count: u32,
    /// True when this batch is a large low-index mesh eligible for `subtract_occluders` scissor-splitting.
    wants_split: bool,
    sw_runs: Range<usize>,
}

enum RenderOp {
    MeshBatch(usize),
    Callback(usize),
    Clear(usize),
}

struct DraftMember {
    job_idx: usize,
    mesh_idx: usize,
    seen: Pixels,
    next: usize,
}

struct DraftBatch {
    texture_id: epaint::TextureId,
    eff_clip: Pixels,
    seen: Pixels,
    occ_range: Range<usize>,
    head: usize,
    tail: usize,
    count: u32,
    wants_split: bool,
    pinned: bool,
}

/// Renderer for a egui based GUI.
pub struct Renderer {
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    output_color_format: wgpu::TextureFormat,

    /// General/greyscale/predictable pipeline. Created lazily when `fast_pipeline` or
    /// `sw_pipeline` covers the default path.
    pipeline: Option<wgpu::RenderPipeline>,

    /// Fast branchless gamma-space pipeline for hardware GPUs (`!greyscale && !predictable`).
    fast_pipeline: Option<wgpu::RenderPipeline>,

    /// Software-rasterizer gamma-space pipeline (`fs_main_gamma_sw`) skipping texture fetch on
    /// `uv == 0` for the font atlas when running on CPU adapters such as llvmpipe.
    sw_pipeline: Option<wgpu::RenderPipeline>,

    /// Software-rasterizer flat-opaque solid pipeline (`vs_solid` / `fs_solid_gamma`, `blend: None`)
    /// sharing `pipeline_layout` so bind groups 0 & 1 remain compatible across switches.
    sw_solid_pipeline: Option<wgpu::RenderPipeline>,
    software_rasterizer: bool,

    /// Draws [`Primitive::Clear`]: overwrites the pixels inside the scissor rect with transparent
    /// black, without blending. Created lazily on first `Primitive::Clear`.
    clear_pipeline: Option<wgpu::RenderPipeline>,

    /// Overwrites what is drawn again with the color behind everything. Made when it is needed first.
    fill: Option<Fill>,

    /// Unified dynamic vertex + index buffer uploaded in one `write_buffer_with` call per frame.
    dynamic_buffer: wgpu::Buffer,
    dynamic_capacity: wgpu::BufferAddress,
    dynamic_vertex_bytes: u64,
    dynamic_index_bytes: u64,
    mesh_batches: Vec<MeshBatch>,
    render_ops: Vec<RenderOp>,
    /// Precomputed back-to-front occluders for `render()` / `render_again()`.
    frame_occluders: Vec<Pixels>,
    frame_job_occ_ranges: Vec<Range<usize>>,
    /// Software-rasterizer solid/textured run splits for dynamic meshes.
    sw_runs: Vec<occlude::SwRun>,

    /// Reusable per-frame scratch buffers for `update_buffers` (zero steady-frame allocations).
    cull_scratch: occlude::CullScratch,
    culled_verts: Vec<Vertex>,
    culled_idxs: Vec<u32>,
    culled_ranges: Vec<Option<(Range<usize>, Range<usize>)>>,
    active_occs_scratch: Vec<Pixels>,
    cb_occs_scratch: Vec<Pixels>,
    own_occs_scratch: Vec<Pixels>,
    draft_batches: Vec<DraftBatch>,
    draft_members: Vec<DraftMember>,
    rebase_idxs_scratch: Vec<u32>,

    uniform_buffer: wgpu::Buffer,
    previous_uniform_buffer_content: UniformBuffer,
    uniform_bind_group: wgpu::BindGroup,
    texture_bind_group_layout: wgpu::BindGroupLayout,

    /// Uniform buffers each holding a single `u32` of texture flags
    /// (see [`texture_flags`]), indexed by that flag value.
    /// Read by the shader when `predictable_texture_filtering` is on.
    texture_flag_buffers: [wgpu::Buffer; NUM_TEXTURE_FLAGS],

    /// Map of egui texture IDs to textures and their associated bindgroups (texture view +
    /// sampler). The texture may be None if the `TextureId` is just a handle to a user-provided
    /// sampler.
    textures: HashMap<epaint::TextureId, Texture>,
    next_user_texture_id: u64,
    samplers: HashMap<epaint::textures::TextureOptions, wgpu::Sampler>,

    options: RendererOptions,

    /// Storage for resources shared with all invocations of [`CallbackTrait`]'s methods.
    ///
    /// See also [`CallbackTrait`].
    pub callback_resources: CallbackResources,
}

fn build_textured_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    output_color_format: wgpu::TextureFormat,
    options: RendererOptions,
    fragment_entry: &str,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            entry_point: Some("vs_main"),
            module,
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 5 * 4,
                step_mode: wgpu::VertexStepMode::Vertex,
                // 0: vec2 position
                // 1: vec2 texture coordinates
                // 2: uint color
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Uint32],
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            unclipped_depth: false,
            conservative: false,
            cull_mode: None,
            front_face: wgpu::FrontFace::default(),
            polygon_mode: wgpu::PolygonMode::default(),
            strip_index_format: None,
        },
        depth_stencil: options.depth_stencil_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            alpha_to_coverage_enabled: false,
            count: options.msaa_samples.max(1),
            mask: !0,
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment_entry),
            targets: &[Some(wgpu::ColorTargetState {
                format: output_color_format,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn build_sw_solid_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    output_color_format: wgpu::TextureFormat,
    options: RendererOptions,
) -> wgpu::RenderPipeline {
    const SOLID_ATTRS: [wgpu::VertexAttribute; 2] = [
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 16,
            shader_location: 2,
        },
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("egui_sw_solid_pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            entry_point: Some("vs_solid"),
            module,
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 5 * 4,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &SOLID_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            unclipped_depth: false,
            conservative: false,
            cull_mode: None,
            front_face: wgpu::FrontFace::default(),
            polygon_mode: wgpu::PolygonMode::default(),
            strip_index_format: None,
        },
        depth_stencil: options.depth_stencil_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            alpha_to_coverage_enabled: false,
            count: options.msaa_samples.max(1),
            mask: !0,
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_solid_gamma"),
            targets: &[Some(wgpu::ColorTargetState {
                format: output_color_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn build_clear_pipeline(
    device: &wgpu::Device,
    output_color_format: wgpu::TextureFormat,
    options: RendererOptions,
) -> wgpu::RenderPipeline {
    profiling::scope!("create_clear_pipeline");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("egui_clear"),
        source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("clear.wgsl"))),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("egui_clear_pipeline_layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("egui_clear_pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            entry_point: Some("vs_main"),
            module: &module,
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: options.depth_stencil_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            alpha_to_coverage_enabled: false,
            count: options.msaa_samples.max(1),
            mask: !0,
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: output_color_format,
                blend: None, // Overwrite the target instead of blending with it.
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn general_fragment_entry(output_color_format: wgpu::TextureFormat) -> &'static str {
    if output_color_format.is_srgb() {
        log::warn!("Detected a linear (sRGBA aware) framebuffer {output_color_format:?}. egui prefers Rgba8Unorm or Bgra8Unorm");
        "fs_main_linear_framebuffer"
    } else {
        "fs_main_gamma_framebuffer" // this is what we prefer
    }
}

impl Renderer {
    /// Creates a renderer for a egui UI.
    ///
    /// `output_color_format` should preferably be [`wgpu::TextureFormat::Rgba8Unorm`] or
    /// [`wgpu::TextureFormat::Bgra8Unorm`], i.e. in gamma-space.
    pub fn new(
        device: &wgpu::Device,
        output_color_format: wgpu::TextureFormat,
        options: RendererOptions,
    ) -> Self {
        Self::new_with_software(device, output_color_format, options, false)
    }

    /// Like [`Self::new`], compiling only the pipelines needed for the adapter kind up front.
    pub fn new_with_software(
        device: &wgpu::Device,
        output_color_format: wgpu::TextureFormat,
        options: RendererOptions,
        software_rasterizer: bool,
    ) -> Self {
        profiling::function_scope!();

        let shader = wgpu::ShaderModuleDescriptor {
            label: Some("egui"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("egui.wgsl"))),
        };
        let module = {
            profiling::scope!("create_shader_module");
            device.create_shader_module(shader)
        };

        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("egui_uniform_buffer"),
            contents: bytemuck::cast_slice(&[UniformBuffer {
                screen_size_in_points: [0.0, 0.0],
                dithering: u32::from(options.dithering),
                predictable_texture_filtering: u32::from(options.predictable_texture_filtering),
                greyscale: 0.0,
                _padding: 0,
            }]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniform_bind_group_layout = {
            profiling::scope!("create_bind_group_layout");
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("egui_uniform_bind_group_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            core::mem::size_of::<UniformBuffer>() as _
                        ),
                        ty: wgpu::BufferBindingType::Uniform,
                    },
                    count: None,
                }],
            })
        };

        let uniform_bind_group = {
            profiling::scope!("create_bind_group");
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("egui_uniform_bind_group"),
                layout: &uniform_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                }],
            })
        };

        let texture_bind_group_layout = {
            profiling::scope!("create_bind_group_layout");
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("egui_texture_bind_group_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(
                                (core::mem::size_of::<u32>() * 4) as _,
                            ),
                            ty: wgpu::BufferBindingType::Uniform,
                        },
                        count: None,
                    },
                ],
            })
        };

        let texture_flag_buffers = core::array::from_fn::<_, NUM_TEXTURE_FLAGS, _>(|flag| {
            let flag = flag as u32;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&format!("egui_texture_flags_{flag}")),
                contents: bytemuck::bytes_of(&[flag, 0, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("egui_pipeline_layout"),
            bind_group_layouts: &[
                Some(&uniform_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let can_specialize = !output_color_format.is_srgb() && !options.predictable_texture_filtering;
        let need_general = !can_specialize || greyscale() > 0.0;
        let pipeline = need_general.then(|| {
            profiling::scope!("create_render_pipeline");
            build_textured_pipeline(
                device,
                "egui_pipeline",
                &pipeline_layout,
                &module,
                output_color_format,
                options,
                general_fragment_entry(output_color_format),
            )
        });
        let fast_pipeline = (can_specialize && !software_rasterizer).then(|| {
            profiling::scope!("create_fast_render_pipeline");
            build_textured_pipeline(
                device,
                "egui_fast_pipeline",
                &pipeline_layout,
                &module,
                output_color_format,
                options,
                "fs_main_gamma_fast",
            )
        });
        let sw_pipeline = (can_specialize && software_rasterizer).then(|| {
            profiling::scope!("create_sw_render_pipeline");
            build_textured_pipeline(
                device,
                "egui_sw_pipeline",
                &pipeline_layout,
                &module,
                output_color_format,
                options,
                "fs_main_gamma_sw",
            )
        });
        let sw_solid_pipeline = (can_specialize && software_rasterizer).then(|| {
            profiling::scope!("create_sw_solid_render_pipeline");
            build_sw_solid_pipeline(device, &pipeline_layout, &module, output_color_format, options)
        });
        let clear_pipeline = None;

        const DYNAMIC_BUFFER_START_CAPACITY: wgpu::BufferAddress =
            ((core::mem::size_of::<Vertex>() + core::mem::size_of::<u32>() * 3) * 1024) as _;

        Self {
            module,
            pipeline_layout,
            output_color_format,
            pipeline,
            fast_pipeline,
            sw_pipeline,
            sw_solid_pipeline,
            software_rasterizer,
            clear_pipeline,
            fill: None,
            dynamic_buffer: create_dynamic_buffer(device, DYNAMIC_BUFFER_START_CAPACITY),
            dynamic_capacity: DYNAMIC_BUFFER_START_CAPACITY,
            dynamic_vertex_bytes: 0,
            dynamic_index_bytes: 0,
            mesh_batches: Vec::with_capacity(64),
            render_ops: Vec::with_capacity(64),
            frame_occluders: Vec::with_capacity(64),
            frame_job_occ_ranges: Vec::with_capacity(64),
            sw_runs: Vec::with_capacity(32),
            cull_scratch: occlude::CullScratch::default(),
            culled_verts: Vec::with_capacity(256),
            culled_idxs: Vec::with_capacity(512),
            culled_ranges: Vec::with_capacity(64),
            active_occs_scratch: Vec::with_capacity(occlude::MAX_OCCLUDERS),
            cb_occs_scratch: Vec::with_capacity(8),
            own_occs_scratch: Vec::with_capacity(8),
            draft_batches: Vec::with_capacity(64),
            draft_members: Vec::with_capacity(128),
            rebase_idxs_scratch: Vec::with_capacity(256),
            uniform_buffer,
            // Buffers on wgpu are zero initialized, so this is indeed its current state!
            previous_uniform_buffer_content: UniformBuffer::zeroed(),
            uniform_bind_group,
            texture_bind_group_layout,
            texture_flag_buffers,
            textures: HashMap::default(),
            next_user_texture_id: 0,
            samplers: HashMap::default(),
            options,
            callback_resources: CallbackResources::default(),
        }
    }

    /// Enables software-rasterizer shader and full-mesh occlusion tuning (for CPU adapters such as
    /// llvmpipe / SwiftShader). Hardware GPUs keep the branchless shader path.
    pub fn set_software_rasterizer(&mut self, on: bool) {
        self.software_rasterizer = on;
    }

    /// Executes the egui renderer onto an existing wgpu renderpass.
    ///
    /// Note that the lifetime of `render_pass` is `'static` which requires a call to [`wgpu::RenderPass::forget_lifetime`].
    /// This allows users to pass resources that live outside of the callback resources to the render pass.
    /// The render pass internally keeps all referenced resources alive as long as necessary.
    /// The only consequence of `forget_lifetime` is that any operation on the parent encoder will cause a runtime error
    /// instead of a compile time error.
    ///
    /// # Panic
    /// Always ensure that [`Renderer::update_buffers`] has been called otherwise calling [`Renderer::render`] will panic!
    pub fn render(
        &self,
        render_pass: &mut wgpu::RenderPass<'static>,
        paint_jobs: &[epaint::ClippedPrimitive],
        screen_descriptor: &ScreenDescriptor,
    ) {
        self.render_in(render_pass, paint_jobs, screen_descriptor, None);
    }

    /// Notes what [`Self::render`] draws. `false` when a callback cannot tell.
    pub fn note(
        paint_jobs: &[epaint::ClippedPrimitive],
        screen_descriptor: &ScreenDescriptor,
        notes: &mut Notes<'_>,
    ) -> bool {
        let ScreenDescriptor { size_in_pixels, pixels_per_point } = *screen_descriptor;
        for epaint::ClippedPrimitive { clip_rect, primitive } in paint_jobs {
            let clip = ScissorRect::new(clip_rect, pixels_per_point, size_in_pixels).pixels();
            if damage::is_empty(clip) {
                notes.jobs.push(clip);
                continue;
            }
            let first = notes.items.len();
            match primitive {
                Primitive::Mesh(mesh) => notes.add_mesh(mesh, clip, pixels_per_point),
                Primitive::Callback(callback) => {
                    let info = PaintCallbackInfo {
                        viewport: callback.rect,
                        clip_rect: *clip_rect,
                        pixels_per_point,
                        screen_size_px: size_in_pixels,
                    };
                    if let Some(callback) = callback.callback.downcast_ref::<Callback>()
                        && !callback.0.note(&info, notes)
                    {
                        return false;
                    }
                }
                Primitive::Clear(rect) => {
                    let rect = clip_rect.intersect(*rect);
                    let area = ScissorRect::new(&rect, pixels_per_point, size_in_pixels).pixels();
                    notes.add(Part { key: damage::key(area), area });
                }
            }
            notes.jobs.push(notes.area_from(first));
        }
        true
    }

    /// Prepares [`Self::render_again`].
    pub fn prepare_fill(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        color: [f32; 4],
    ) {
        let fill = self.fill.get_or_insert_with(|| Fill::new(device, format, color));
        if fill.color != color {
            fill.color = color;
            queue.write_buffer(&fill.uniform, 0, bytemuck::bytes_of(&color));
        }
    }

    /// Draws `areas` of a frame over what the target shows. Without multisampling, depth and stencil.
    /// `jobs` is from [`Self::note`].
    pub fn render_again(
        &self,
        render_pass: &mut wgpu::RenderPass<'static>,
        paint_jobs: &[epaint::ClippedPrimitive],
        screen_descriptor: &ScreenDescriptor,
        jobs: &[Pixels],
        areas: &[Pixels],
    ) {
        let fill = self.fill.as_ref().expect("You must call .prepare_fill() before .render_again()");
        for area in areas {
            let [left, top, right, bottom] = area.map(|v| v as u32);
            let [width, height] = screen_descriptor.size_in_pixels.map(|v| v as f32);
            render_pass.set_viewport(0.0, 0.0, width, height, 0.0, 1.0);
            render_pass.set_scissor_rect(left, top, right - left, bottom - top);
            render_pass.set_pipeline(&fill.pipeline);
            render_pass.set_blend_constant(wgpu::Color::TRANSPARENT);
            render_pass.set_bind_group(0, &fill.bind_group, &[]);
            render_pass.draw(0..3, 0..1);
            self.render_in(render_pass, paint_jobs, screen_descriptor, Some((jobs, *area)));
        }
    }

    /// Where each of `paint_jobs` draws, and what cuts off everything.
    fn render_in(
        &self,
        render_pass: &mut wgpu::RenderPass<'static>,
        paint_jobs: &[epaint::ClippedPrimitive],
        screen_descriptor: &ScreenDescriptor,
        within: Option<(&[Pixels], Pixels)>,
    ) {
        profiling::function_scope!();

        let pixels_per_point = screen_descriptor.pixels_per_point;
        let size_in_pixels = screen_descriptor.size_in_pixels;
        let greyscale = self.previous_uniform_buffer_content.greyscale > 0.0;
        let textured_pipeline = if greyscale {
            self.pipeline
                .as_ref()
                .or(self.fast_pipeline.as_ref())
                .or(self.sw_pipeline.as_ref())
                .expect("at least one egui pipeline initialized")
        } else if self.software_rasterizer {
            self.sw_pipeline
                .as_ref()
                .or(self.fast_pipeline.as_ref())
                .or(self.pipeline.as_ref())
                .expect("at least one egui pipeline initialized")
        } else {
            self.fast_pipeline
                .as_ref()
                .or(self.pipeline.as_ref())
                .or(self.sw_pipeline.as_ref())
                .expect("at least one egui pipeline initialized")
        };

        let limit = within.map(|(_, limit)| limit);

        RENDER_SCRATCH.with(|scratch| {
            let mut scratch = scratch.borrow_mut();
            let RenderScratch { strips, .. } = &mut *scratch;

            let solid_sw = (self.software_rasterizer && !greyscale)
                .then_some(self.sw_solid_pipeline.as_ref())
                .flatten();

            let mut state = EguiPass {
                textured: textured_pipeline,
                solid_sw,
                uniform_bind_group: &self.uniform_bind_group,
                size_in_pixels,
                pipeline: ActivePipeline::None,
                uniform_bound: false,
                viewport_default: false,
                scissor: None,
                bind_group_1: None,
                bound_buffers: 0,
                occluders: &[],
            };

            for op in &self.render_ops {
                match *op {
                    RenderOp::MeshBatch(batch_idx) => {
                        let batch = &self.mesh_batches[batch_idx];
                        if batch.index_count == 0 {
                            continue;
                        }
                        let (clip_px, seen_px) = if let Some((_, lim)) = within {
                            let seen_in_lim = damage::overlap(batch.seen, lim);
                            if damage::is_empty(seen_in_lim) {
                                continue;
                            }
                            let c = damage::overlap(batch.eff_clip, lim);
                            if damage::is_empty(c) {
                                continue;
                            }
                            (c, seen_in_lim)
                        } else {
                            (batch.eff_clip, batch.seen)
                        };
                        let Some(Texture { bind_group, .. }) = self.textures.get(&batch.texture_id) else {
                            log::warn!("Missing texture: {:?}", batch.texture_id);
                            continue;
                        };
                        let occs: &[Pixels] = &self.frame_occluders[batch.occ_range.clone()];
                        if !occs.is_empty() && occlude::is_fully_occluded(seen_px, occs) {
                            continue;
                        }
                        if batch.wants_split && !occs.is_empty() {
                            occlude::subtract_occluders(clip_px, seen_px, occs, strips);
                            if strips.is_empty() {
                                continue;
                            }
                        } else {
                            strips.clear();
                            strips.push(clip_px);
                        }
                        state.set_viewport(render_pass, 0.0, 0.0);
                        if state.bind_buffers(1) {
                            render_pass.set_vertex_buffer(
                                0,
                                self.dynamic_buffer.slice(0..self.dynamic_vertex_bytes),
                            );
                            render_pass.set_index_buffer(
                                self.dynamic_buffer.slice(
                                    self.dynamic_vertex_bytes
                                        ..self.dynamic_vertex_bytes + self.dynamic_index_bytes,
                                ),
                                wgpu::IndexFormat::Uint32,
                            );
                        }
                        if state.is_software_rasterizer() && !batch.sw_runs.is_empty() {
                            state.set_bind_group_1(render_pass, batch.texture_id, bind_group);
                            for &strip in strips.iter() {
                                let [l, t, r, b] = strip.map(|v| v as u32);
                                state.set_scissor(render_pass, [l, t, r - l, b - t]);
                                for run in &self.sw_runs[batch.sw_runs.clone()] {
                                    if run.solid {
                                        state.ensure_solid_sw(render_pass);
                                    } else {
                                        state.ensure_textured(render_pass);
                                    }
                                    let idx_r = (batch.first_index + run.indices.start)
                                        ..(batch.first_index + run.indices.end);
                                    render_pass.draw_indexed(idx_r, batch.base_vertex, 0..1);
                                }
                            }
                        } else {
                            state.ensure_textured(render_pass);
                            state.set_bind_group_1(render_pass, batch.texture_id, bind_group);
                            let range = batch.first_index..(batch.first_index + batch.index_count);
                            for &strip in strips.iter() {
                                let [l, t, r, b] = strip.map(|v| v as u32);
                                state.set_scissor(render_pass, [l, t, r - l, b - t]);
                                render_pass.draw_indexed(range.clone(), batch.base_vertex, 0..1);
                            }
                        }
                    }
                    RenderOp::Callback(i) => {
                        if let Some((jobs, lim)) = within
                            && damage::is_empty(damage::overlap(jobs[i], lim))
                        {
                            continue;
                        }
                        let epaint::ClippedPrimitive { clip_rect, primitive } = &paint_jobs[i];
                        let rect = ScissorRect::new(clip_rect, pixels_per_point, size_in_pixels)
                            .within(limit);
                        if rect.width == 0 || rect.height == 0 {
                            continue;
                        }
                        let Primitive::Callback(callback) = primitive else {
                            continue;
                        };
                        let Some(cbfn) = callback.callback.downcast_ref::<Callback>() else {
                            continue;
                        };
                        let occs: &[Pixels] = self
                            .frame_job_occ_ranges
                            .get(i)
                            .map_or(&[], |r| &self.frame_occluders[r.clone()]);

                        let info = PaintCallbackInfo {
                            viewport: callback.rect,
                            clip_rect: match limit {
                                Some(lim) => clip_rect.intersect(points(lim, pixels_per_point)),
                                None => *clip_rect,
                            },
                            pixels_per_point,
                            screen_size_px: size_in_pixels,
                        };

                        let viewport_px = info.viewport_in_pixels();
                        if viewport_px.width_px > 0 && viewport_px.height_px > 0 {
                            profiling::scope!("callback");
                            if cbfn.0.keeps_egui_pipeline() {
                                state.occluders = occs;
                                cbfn.0.paint_in_egui(
                                    info,
                                    render_pass,
                                    &self.callback_resources,
                                    &mut state,
                                );
                                state.occluders = &[];
                            } else {
                                // Upstream egui-wgpu binds egui's pipeline and group-0 uniform
                                // buffer before external callbacks (some callbacks reuse group 0).
                                state.ensure_textured(render_pass);
                                state.set_scissor(
                                    render_pass,
                                    [rect.x, rect.y, rect.width, rect.height],
                                );
                                render_pass.set_viewport(
                                    viewport_px.left_px as f32,
                                    viewport_px.top_px as f32,
                                    viewport_px.width_px as f32,
                                    viewport_px.height_px as f32,
                                    0.0,
                                    1.0,
                                );
                                cbfn.0.paint(info, render_pass, &self.callback_resources);
                                state.reset_all();
                            }
                        }
                    }
                    RenderOp::Clear(i) => {
                        if let Some((jobs, lim)) = within
                            && damage::is_empty(damage::overlap(jobs[i], lim))
                        {
                            continue;
                        }
                        let epaint::ClippedPrimitive { clip_rect, primitive } = &paint_jobs[i];
                        let Primitive::Clear(clear_rect) = primitive else {
                            continue;
                        };
                        let rect = ScissorRect::new(
                            &clip_rect.intersect(*clear_rect),
                            pixels_per_point,
                            size_in_pixels,
                        )
                        .within(limit);
                        if rect.width > 0 && rect.height > 0 {
                            let clear_pipeline = self
                                .clear_pipeline
                                .as_ref()
                                .expect("clear pipeline initialized in update_buffers");
                            state.set_viewport(render_pass, 0.0, 0.0);
                            state.set_scissor(render_pass, [rect.x, rect.y, rect.width, rect.height]);
                            if state.pipeline != ActivePipeline::Clear {
                                render_pass.set_pipeline(clear_pipeline);
                                state.pipeline = ActivePipeline::Clear;
                            }
                            render_pass.draw(0..3, 0..1);
                        }
                    }
                }
            }
        });

        render_pass.set_scissor_rect(0, 0, size_in_pixels[0], size_in_pixels[1]);
    }

    /// Should be called before [`Self::render`].
    pub fn update_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: epaint::TextureId,
        image_delta: &epaint::ImageDelta,
    ) {
        profiling::function_scope!();

        let width = image_delta.image.width() as u32;
        let height = image_delta.image.height() as u32;

        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };

        let data_bytes: &[u8] = match &image_delta.image {
            epaint::ImageData::Color(image) => bytemuck::cast_slice(image.pixels()),
        };

        let queue_write_data_to_texture = |texture, origin| {
            profiling::scope!("write_texture");
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin,
                    aspect: wgpu::TextureAspect::All,
                },
                data_bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width),
                    rows_per_image: Some(height),
                },
                size,
            );
        };

        // Use same label for all resources associated with this texture id (no point in retyping the type)
        let label_str = format!("egui_texid_{id:?}");
        let label = Some(label_str.as_str());

        let (texture, origin, bind_group) = if let Some(pos) = image_delta.pos {
            // update the existing texture
            let Texture {
                texture,
                bind_group,
                options,
            } = self
                .textures
                .remove(&id)
                .expect("Tried to update a texture that has not been allocated yet.");
            let texture = texture.expect("Tried to update user texture.");
            let options = options.expect("Tried to update user texture.");
            let origin = wgpu::Origin3d {
                x: pos[0] as u32,
                y: pos[1] as u32,
                z: 0,
            };

            (
                texture,
                origin,
                // If the TextureOptions are the same as the previous ones, we can reuse the bind group. Otherwise we
                // have to recreate it.
                if image_delta.options == options {
                    Some(bind_group)
                } else {
                    None
                },
            )
        } else {
            // allocate a new texture
            let texture = {
                profiling::scope!("create_texture");
                device.create_texture(&wgpu::TextureDescriptor {
                    label,
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
                })
            };
            let origin = wgpu::Origin3d::ZERO;
            (texture, origin, None)
        };

        let bind_group = bind_group.unwrap_or_else(|| {
            let nearest =
                image_delta.options.magnification == epaint::textures::TextureFilter::Nearest;
            let wrap_mode = wrap_mode_flag(image_delta.options.wrap_mode);
            let sampler = self
                .samplers
                .entry(image_delta.options)
                .or_insert_with(|| create_sampler(image_delta.options, device));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label,
                layout: &self.texture_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.texture_flag_buffers
                            [texture_flags(nearest, wrap_mode, id == epaint::TextureId::Managed(0))]
                            .as_entire_binding(),
                    },
                ],
            })
        });

        queue_write_data_to_texture(&texture, origin);

        // A full update must (re)create the texture at exactly the delta's size,
        // or glyph UVs (normalized by the CPU atlas size) will sample the wrong rows.
        debug_assert!(
            image_delta.pos.is_some() || [texture.width(), texture.height()] == [width, height],
            "egui texture {id:?}: GPU texture is {}x{} but full delta is {width}x{height}",
            texture.width(),
            texture.height(),
        );

        self.textures.insert(
            id,
            Texture {
                texture: Some(texture),
                bind_group,
                options: Some(image_delta.options),
            },
        );
    }

    pub fn free_texture(&mut self, id: &epaint::TextureId) {
        if let Some(texture) = self.textures.remove(id).and_then(|t| t.texture) {
            texture.destroy();
        }
    }

    /// Get the WGPU texture and bind group associated to a texture that has been allocated by egui.
    ///
    /// This could be used by custom paint hooks to render images that have been added through
    /// [`epaint::Context::load_texture`](https://docs.rs/egui/latest/egui/struct.Context.html#method.load_texture).
    pub fn texture(&self, id: &epaint::TextureId) -> Option<&Texture> {
        self.textures.get(id)
    }

    /// Registers a [`wgpu::Texture`] with a [`epaint::TextureId`].
    ///
    /// This enables the application to reference the texture inside an image ui element.
    /// This effectively enables off-screen rendering inside the egui UI. Texture must have
    /// the texture format [`wgpu::TextureFormat::Rgba8Unorm`].
    pub fn register_native_texture(
        &mut self,
        device: &wgpu::Device,
        texture: &wgpu::TextureView,
        texture_filter: wgpu::FilterMode,
    ) -> epaint::TextureId {
        self.register_native_texture_with_sampler_options(
            device,
            texture,
            wgpu::SamplerDescriptor {
                label: Some(format!("egui_user_image_{}", self.next_user_texture_id).as_str()),
                mag_filter: texture_filter,
                min_filter: texture_filter,
                ..Default::default()
            },
        )
    }

    /// Registers a [`wgpu::Texture`] with an existing [`epaint::TextureId`].
    ///
    /// This enables applications to reuse [`epaint::TextureId`]s.
    pub fn update_egui_texture_from_wgpu_texture(
        &mut self,
        device: &wgpu::Device,
        texture: &wgpu::TextureView,
        texture_filter: wgpu::FilterMode,
        id: epaint::TextureId,
    ) {
        self.update_egui_texture_from_wgpu_texture_with_sampler_options(
            device,
            texture,
            wgpu::SamplerDescriptor {
                label: Some(format!("egui_user_image_{}", self.next_user_texture_id).as_str()),
                mag_filter: texture_filter,
                min_filter: texture_filter,
                ..Default::default()
            },
            id,
        );
    }

    /// Registers a [`wgpu::Texture`] with a [`epaint::TextureId`] while also accepting custom
    /// [`wgpu::SamplerDescriptor`] options.
    ///
    /// This allows applications to specify individual minification/magnification filters as well as
    /// custom mipmap and tiling options.
    ///
    /// The texture must have the format [`wgpu::TextureFormat::Rgba8Unorm`].
    /// Any compare function supplied in the [`wgpu::SamplerDescriptor`] will be ignored.
    #[expect(clippy::needless_pass_by_value)] // false positive
    pub fn register_native_texture_with_sampler_options(
        &mut self,
        device: &wgpu::Device,
        texture: &wgpu::TextureView,
        sampler_descriptor: wgpu::SamplerDescriptor<'_>,
    ) -> epaint::TextureId {
        profiling::function_scope!();

        let nearest = sampler_descriptor.mag_filter == wgpu::FilterMode::Nearest;
        let wrap_mode = address_mode_wrap_flag(sampler_descriptor.address_mode_u);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: None,
            ..sampler_descriptor
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(format!("egui_user_image_{}", self.next_user_texture_id).as_str()),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(texture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.texture_flag_buffers[texture_flags(nearest, wrap_mode, false)]
                        .as_entire_binding(),
                },
            ],
        });

        let id = epaint::TextureId::User(self.next_user_texture_id);
        self.textures.insert(
            id,
            Texture {
                texture: None,
                bind_group,
                options: None,
            },
        );
        self.next_user_texture_id += 1;

        id
    }

    /// Registers a [`wgpu::Texture`] with an existing [`epaint::TextureId`] while also accepting custom
    /// [`wgpu::SamplerDescriptor`] options.
    ///
    /// This allows applications to reuse [`epaint::TextureId`]s created with custom sampler options.
    #[expect(clippy::needless_pass_by_value)] // false positive
    pub fn update_egui_texture_from_wgpu_texture_with_sampler_options(
        &mut self,
        device: &wgpu::Device,
        texture: &wgpu::TextureView,
        sampler_descriptor: wgpu::SamplerDescriptor<'_>,
        id: epaint::TextureId,
    ) {
        profiling::function_scope!();

        let Texture {
            bind_group: user_texture_binding,
            ..
        } = self
            .textures
            .get_mut(&id)
            .expect("Tried to update a texture that has not been allocated yet.");

        let nearest = sampler_descriptor.mag_filter == wgpu::FilterMode::Nearest;
        let wrap_mode = address_mode_wrap_flag(sampler_descriptor.address_mode_u);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: None,
            ..sampler_descriptor
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(format!("egui_user_image_{}", self.next_user_texture_id).as_str()),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(texture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.texture_flag_buffers[texture_flags(nearest, wrap_mode, false)]
                        .as_entire_binding(),
                },
            ],
        });

        *user_texture_binding = bind_group;
    }

    /// Uploads the uniform, vertex and index data used by the renderer.
    /// Should be called before [`Self::render`].
    ///
    /// Returns all user-defined command buffers gathered from [`CallbackTrait::prepare`] & [`CallbackTrait::finish_prepare`] callbacks.
    pub fn update_buffers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        paint_jobs: &[epaint::ClippedPrimitive],
        screen_descriptor: &ScreenDescriptor,
    ) -> Vec<wgpu::CommandBuffer> {
        profiling::function_scope!();

        let screen_size_in_points = screen_descriptor.screen_size_in_points();

        let uniform_buffer_content = UniformBuffer {
            screen_size_in_points,
            dithering: u32::from(self.options.dithering),
            predictable_texture_filtering: u32::from(self.options.predictable_texture_filtering),
            greyscale: greyscale(),
            _padding: 0,
        };
        if uniform_buffer_content != self.previous_uniform_buffer_content {
            profiling::scope!("update uniforms");
            queue.write_buffer(
                &self.uniform_buffer,
                0,
                bytemuck::cast_slice(&[uniform_buffer_content]),
            );
            self.previous_uniform_buffer_content = uniform_buffer_content;
        }

        // Gather prepare callbacks and run back-to-front geometry-level occlusion culling in one
        // pass so occluded opaque panel/card quads are removed before upload (zero extra draw calls).
        // Hardware GPUs cap the scan to the first 48 indices (catching full-window/panel background
        // quads while keeping dynamic text meshes essentially free); software rasterizers scan deep.
        let scale = screen_descriptor.pixels_per_point;
        let size_in_pixels = screen_descriptor.size_in_pixels;
        let max_scan_indices = if self.software_rasterizer {
            1536
        } else {
            1024
        };

        if uniform_buffer_content.greyscale > 0.0 && self.pipeline.is_none() {
            profiling::scope!("create_render_pipeline");
            self.pipeline = Some(build_textured_pipeline(
                device,
                "egui_pipeline",
                &self.pipeline_layout,
                &self.module,
                self.output_color_format,
                self.options,
                general_fragment_entry(self.output_color_format),
            ));
        }
        if self.software_rasterizer
            && !self.output_color_format.is_srgb()
            && !self.options.predictable_texture_filtering
        {
            if self.sw_pipeline.is_none() {
                profiling::scope!("create_sw_render_pipeline");
                self.sw_pipeline = Some(build_textured_pipeline(
                    device,
                    "egui_sw_pipeline",
                    &self.pipeline_layout,
                    &self.module,
                    self.output_color_format,
                    self.options,
                    "fs_main_gamma_sw",
                ));
            }
            if self.sw_solid_pipeline.is_none() {
                profiling::scope!("create_sw_solid_render_pipeline");
                self.sw_solid_pipeline = Some(build_sw_solid_pipeline(
                    device,
                    &self.pipeline_layout,
                    &self.module,
                    self.output_color_format,
                    self.options,
                ));
            }
        }
        let mut callbacks = Vec::new();
        let mut mesh_count = 0usize;
        for clipped_primitive in paint_jobs {
            match &clipped_primitive.primitive {
                Primitive::Mesh(_) => mesh_count += 1,
                Primitive::Callback(callback) => {
                    if let Some(c) = callback.callback.downcast_ref::<Callback>() {
                        callbacks.push(c.0.as_ref());
                    } else {
                        log::warn!("Unknown paint callback: expected `egui_wgpu::Callback`");
                    }
                }
                Primitive::Clear(_) => {
                    if self.clear_pipeline.is_none() {
                        self.clear_pipeline = Some(build_clear_pipeline(
                            device,
                            self.output_color_format,
                            self.options,
                        ));
                    }
                }
            }
        }

        self.mesh_batches.clear();
        self.render_ops.clear();
        self.frame_occluders.clear();
        self.frame_job_occ_ranges.clear();
        self.frame_job_occ_ranges.resize(paint_jobs.len(), 0..0);
        self.sw_runs.clear();
        self.culled_verts.clear();
        self.culled_idxs.clear();
        self.culled_ranges.clear();
        self.culled_ranges.resize(mesh_count, None);
        self.draft_batches.clear();
        self.draft_members.clear();

        {
            profiling::scope!("cull_geometry");
            self.active_occs_scratch.clear();
            let mut mesh_idx = mesh_count;
            for (i, epaint::ClippedPrimitive { clip_rect, primitive }) in
                paint_jobs.iter().enumerate().rev()
            {
                let rect = ScissorRect::new(clip_rect, scale, size_in_pixels);
                let clip_px = rect.pixels();
                match primitive {
                    Primitive::Mesh(mesh) => {
                        mesh_idx -= 1;
                        if rect.width == 0 || rect.height == 0 {
                            continue;
                        }
                        if !self.active_occs_scratch.is_empty() {
                            let start = self.frame_occluders.len();
                            self.frame_occluders.extend_from_slice(&self.active_occs_scratch);
                            self.frame_job_occ_ranges[i] = start..self.frame_occluders.len();
                        }
                        self.own_occs_scratch.clear();
                        let should_scan = mesh.texture_id == epaint::TextureId::Managed(0)
                            && mesh.indices.len() >= 6
                            && (self.software_rasterizer
                                || mesh.indices.len() <= 1280
                                || !self.active_occs_scratch.is_empty());
                        if should_scan {
                            self.culled_ranges[mesh_idx] = occlude::cull_mesh_geometry_into(
                                &mesh.vertices,
                                &mesh.indices,
                                mesh.texture_id,
                                scale,
                                clip_px,
                                max_scan_indices,
                                &self.active_occs_scratch,
                                &mut self.own_occs_scratch,
                                &mut self.cull_scratch,
                                &mut self.culled_verts,
                                &mut self.culled_idxs,
                            );
                        }
                        for &occ in &self.own_occs_scratch {
                            occlude::push_occluder(&mut self.active_occs_scratch, occ);
                        }
                    }
                    Primitive::Callback(callback) => {
                        let Some(cbfn) = callback.callback.downcast_ref::<Callback>() else {
                            continue;
                        };
                        if rect.width == 0 || rect.height == 0 {
                            continue;
                        }
                        if cbfn.0.keeps_egui_pipeline() {
                            if !self.active_occs_scratch.is_empty() {
                                let start = self.frame_occluders.len();
                                self.frame_occluders
                                    .extend_from_slice(&self.active_occs_scratch);
                                self.frame_job_occ_ranges[i] = start..self.frame_occluders.len();
                            }
                            let info = PaintCallbackInfo {
                                viewport: callback.rect,
                                clip_rect: *clip_rect,
                                pixels_per_point: scale,
                                screen_size_px: size_in_pixels,
                            };
                            self.cb_occs_scratch.clear();
                            cbfn.0.occluders(&info, &mut self.cb_occs_scratch);
                            for &occ in &self.cb_occs_scratch {
                                occlude::push_occluder(
                                    &mut self.active_occs_scratch,
                                    damage::overlap(occ, clip_px),
                                );
                            }
                        } else {
                            self.active_occs_scratch.clear();
                        }
                    }
                    Primitive::Clear(_) => {
                        self.active_occs_scratch.clear();
                    }
                }
            }
        }

        // Batch contiguous dynamic meshes sharing (texture_id, effective scissor) while skipping
        // fully-occluded/empty meshes and preserving exact painter's order on overlapping bounds.
        let full_px: Pixels = [0, 0, size_in_pixels[0] as i32, size_in_pixels[1] as i32];
        let split_idx_cap = if self.software_rasterizer { 256 } else { 64 };
        let mut vertex_count = 0usize;
        let mut index_count = 0usize;
        {
            profiling::scope!("batch_dynamic_meshes");
            let mut m = 0usize;
            let mut run_start = 0usize;
            let mut flush_run = |draft_batches: &[DraftBatch],
                                 render_ops: &mut Vec<RenderOp>,
                                 run_start: &mut usize| {
                for b in *run_start..draft_batches.len() {
                    render_ops.push(RenderOp::MeshBatch(b));
                }
                *run_start = draft_batches.len();
            };

            for (i, epaint::ClippedPrimitive { clip_rect, primitive }) in
                paint_jobs.iter().enumerate()
            {
                match primitive {
                    Primitive::Mesh(mesh) => {
                        let mesh_idx = m;
                        m += 1;
                        let rect = ScissorRect::new(clip_rect, scale, size_in_pixels);
                        if rect.width == 0 || rect.height == 0 {
                            continue;
                        }
                        let (verts, idxs, was_culled): (&[Vertex], &[u32], bool) =
                            match &self.culled_ranges[mesh_idx] {
                                Some((vr, ir)) => (
                                    &self.culled_verts[vr.clone()],
                                    &self.culled_idxs[ir.clone()],
                                    true,
                                ),
                                None => (mesh.vertices.as_slice(), mesh.indices.as_slice(), false),
                            };
                        if idxs.is_empty() {
                            continue;
                        }
                        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
                        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
                        if was_culled {
                            for &idx in idxs {
                                let p = verts[idx as usize].pos;
                                min_x = min_x.min(p.x);
                                min_y = min_y.min(p.y);
                                max_x = max_x.max(p.x);
                                max_y = max_y.max(p.y);
                            }
                        } else {
                            for v in verts {
                                let p = v.pos;
                                min_x = min_x.min(p.x);
                                min_y = min_y.min(p.y);
                                max_x = max_x.max(p.x);
                                max_y = max_y.max(p.y);
                            }
                        }
                        let area_px: Pixels = [
                            (min_x * scale).floor() as i32,
                            (min_y * scale).floor() as i32,
                            (max_x * scale).ceil() as i32,
                            (max_y * scale).ceil() as i32,
                        ];
                        let clip_px = rect.pixels();
                        let seen = damage::overlap(area_px, clip_px);
                        if damage::is_empty(seen) {
                            continue;
                        }
                        let occ_range = self.frame_job_occ_ranges[i].clone();
                        let occs = &self.frame_occluders[occ_range.clone()];
                        if !occs.is_empty() && occlude::is_fully_occluded(seen, occs) {
                            continue;
                        }
                        vertex_count += verts.len();
                        index_count += idxs.len();

                        let eff_clip = if damage::overlap(area_px, clip_px) == area_px {
                            full_px
                        } else {
                            clip_px
                        };
                        let seen_area =
                            i64::from(seen[2] - seen[0]) * i64::from(seen[3] - seen[1]);
                        let wants_split =
                            !occs.is_empty() && seen_area >= 120_000 && idxs.len() <= split_idx_cap;
                        let sw_candidate = self.software_rasterizer
                            && mesh.texture_id == epaint::TextureId::Managed(0)
                            && idxs.len() <= 2048;
                        let pinned = wants_split || sw_candidate;

                        let mut target = None;
                        if !pinned {
                            for b in (run_start..self.draft_batches.len()).rev() {
                                let db = &self.draft_batches[b];
                                if !db.pinned
                                    && db.texture_id == mesh.texture_id
                                    && db.eff_clip == eff_clip
                                {
                                    target = Some(b);
                                    break;
                                }
                                if !damage::is_empty(damage::overlap(db.seen, seen)) {
                                    let mut hit = false;
                                    let mut cur = db.head;
                                    while cur != usize::MAX {
                                        let m_node = &self.draft_members[cur];
                                        if !damage::is_empty(damage::overlap(m_node.seen, seen)) {
                                            hit = true;
                                            break;
                                        }
                                        cur = m_node.next;
                                    }
                                    if hit {
                                        break;
                                    }
                                }
                            }
                        }

                        let node_idx = self.draft_members.len();
                        self.draft_members.push(DraftMember {
                            job_idx: i,
                            mesh_idx,
                            seen,
                            next: usize::MAX,
                        });
                        if let Some(b) = target {
                            let db = &mut self.draft_batches[b];
                            self.draft_members[db.tail].next = node_idx;
                            db.tail = node_idx;
                            db.count += 1;
                            db.seen = [
                                db.seen[0].min(seen[0]),
                                db.seen[1].min(seen[1]),
                                db.seen[2].max(seen[2]),
                                db.seen[3].max(seen[3]),
                            ];
                            db.occ_range = occ_range;
                        } else {
                            self.draft_batches.push(DraftBatch {
                                texture_id: mesh.texture_id,
                                eff_clip,
                                seen,
                                occ_range,
                                head: node_idx,
                                tail: node_idx,
                                count: 1,
                                wants_split,
                                pinned,
                            });
                        }
                    }
                    Primitive::Callback(_) => {
                        flush_run(&self.draft_batches, &mut self.render_ops, &mut run_start);
                        self.render_ops.push(RenderOp::Callback(i));
                    }
                    Primitive::Clear(_) => {
                        flush_run(&self.draft_batches, &mut self.render_ops, &mut run_start);
                        self.render_ops.push(RenderOp::Clear(i));
                    }
                }
            }
            flush_run(&self.draft_batches, &mut self.render_ops, &mut run_start);
        }

        self.dynamic_vertex_bytes = (core::mem::size_of::<Vertex>() * vertex_count) as u64;
        self.dynamic_index_bytes = (core::mem::size_of::<u32>() * index_count) as u64;
        let total_bytes = self.dynamic_vertex_bytes + self.dynamic_index_bytes;

        if total_bytes > 0 {
            profiling::scope!("upload_geometry");

            if self.dynamic_capacity < total_bytes {
                self.dynamic_capacity = (self.dynamic_capacity * 2).at_least(total_bytes);
                self.dynamic_buffer = create_dynamic_buffer(device, self.dynamic_capacity);
            }

            let staging = queue.write_buffer_with(
                &self.dynamic_buffer,
                0,
                #[expect(clippy::unwrap_used)] // total_bytes > 0 checked above
                NonZeroU64::new(total_bytes).unwrap(),
            );
            let Some(mut staging) = staging else {
                panic!(
                    "Failed to create staging buffer for geometry. Vertices: {vertex_count}, indices: {index_count}, required: {total_bytes} bytes, capacity: {} bytes",
                    self.dynamic_capacity
                );
            };

            let mut vertex_byte_offset = 0usize;
            let mut index_byte_offset = self.dynamic_vertex_bytes as usize;
            let mut base_vertex = 0i32;
            let mut first_index = 0u32;

            for db in &self.draft_batches {
                let batch_base_vertex = base_vertex;
                let batch_first_index = first_index;
                let mut local_vert_offset = 0u32;
                let mut batch_index_count = 0u32;
                let mut sw_runs = 0..0;
                let single_member = db.count == 1;

                let mut cur = db.head;
                while cur != usize::MAX {
                    let DraftMember { job_idx, mesh_idx, next, .. } = self.draft_members[cur];
                    cur = next;
                    let Primitive::Mesh(mesh) = &paint_jobs[job_idx].primitive else {
                        unreachable!()
                    };
                    let (verts, idxs): (&[Vertex], &[u32]) = match &self.culled_ranges[mesh_idx] {
                        Some((vr, ir)) => (
                            &self.culled_verts[vr.clone()],
                            &self.culled_idxs[ir.clone()],
                        ),
                        None => (mesh.vertices.as_slice(), mesh.indices.as_slice()),
                    };
                    let v_bytes = verts.len() * core::mem::size_of::<Vertex>();
                    let i_bytes = idxs.len() * core::mem::size_of::<u32>();
                    if v_bytes > 0 {
                        staging
                            .slice(vertex_byte_offset..vertex_byte_offset + v_bytes)
                            .copy_from_slice(bytemuck::cast_slice(verts));
                    }
                    if i_bytes > 0 {
                        if local_vert_offset == 0 {
                            staging
                                .slice(index_byte_offset..index_byte_offset + i_bytes)
                                .copy_from_slice(bytemuck::cast_slice(idxs));
                        } else {
                            self.rebase_idxs_scratch.clear();
                            self.rebase_idxs_scratch
                                .extend(idxs.iter().map(|&idx| idx + local_vert_offset));
                            staging
                                .slice(index_byte_offset..index_byte_offset + i_bytes)
                                .copy_from_slice(bytemuck::cast_slice(&self.rebase_idxs_scratch));
                        }
                    }
                    if single_member
                        && self.software_rasterizer
                        && mesh.texture_id == epaint::TextureId::Managed(0)
                        && !idxs.is_empty()
                        && idxs.len() <= 2048
                    {
                        let start = self.sw_runs.len();
                        occlude::scan_sw_solid_runs(
                            verts,
                            idxs,
                            mesh.texture_id,
                            scale,
                            &mut self.sw_runs,
                        );
                        if self.sw_runs[start..].iter().any(|r| r.solid) {
                            sw_runs = start..self.sw_runs.len();
                        } else {
                            self.sw_runs.truncate(start);
                        }
                    }
                    vertex_byte_offset += v_bytes;
                    index_byte_offset += i_bytes;
                    local_vert_offset += verts.len() as u32;
                    batch_index_count += idxs.len() as u32;
                }

                self.mesh_batches.push(MeshBatch {
                    texture_id: db.texture_id,
                    eff_clip: db.eff_clip,
                    seen: db.seen,
                    occ_range: db.occ_range.clone(),
                    base_vertex: batch_base_vertex,
                    first_index: batch_first_index,
                    index_count: batch_index_count,
                    wants_split: db.wants_split,
                    sw_runs,
                });
                base_vertex += local_vert_offset as i32;
                first_index += batch_index_count;
            }
        }

        let mut user_cmd_bufs = Vec::new();
        {
            profiling::scope!("prepare callbacks");
            for callback in &callbacks {
                user_cmd_bufs.extend(callback.prepare(
                    device,
                    queue,
                    screen_descriptor,
                    encoder,
                    &mut self.callback_resources,
                ));
            }
        }
        {
            profiling::scope!("finish prepare callbacks");
            for callback in &callbacks {
                user_cmd_bufs.extend(callback.finish_prepare(
                    device,
                    queue,
                    encoder,
                    &mut self.callback_resources,
                ));
            }
        }

        user_cmd_bufs
    }
}

/// Set in bit 0 of the texture flags if the sampler uses nearest filtering.
///
/// Must match `TEX_FLAG_NEAREST` in `egui.wgsl`.
const TEX_FLAG_NEAREST: u32 = 1;

/// Wrap modes, stored in bits 1+ of the texture flags.
///
/// Must match the `WRAP_MODE_*` constants in `egui.wgsl`.
const WRAP_MODE_CLAMP_TO_EDGE: u32 = 0;
const WRAP_MODE_REPEAT: u32 = 1;
const WRAP_MODE_MIRRORED_REPEAT: u32 = 2;

/// Set in bit 3 of the texture flags if texel `(0, 0)` is opaque white (the font atlas).
///
/// Must match `TEX_FLAG_WHITE_ZERO` in `egui.wgsl`.
const TEX_FLAG_WHITE_ZERO: u32 = 8;

/// Number of distinct values [`texture_flags`] can return (0..14).
const NUM_TEXTURE_FLAGS: usize = 16;

fn wrap_mode_flag(wrap_mode: epaint::textures::TextureWrapMode) -> u32 {
    match wrap_mode {
        epaint::textures::TextureWrapMode::ClampToEdge => WRAP_MODE_CLAMP_TO_EDGE,
        epaint::textures::TextureWrapMode::Repeat => WRAP_MODE_REPEAT,
        epaint::textures::TextureWrapMode::MirroredRepeat => WRAP_MODE_MIRRORED_REPEAT,
    }
}

fn address_mode_wrap_flag(address_mode: wgpu::AddressMode) -> u32 {
    match address_mode {
        wgpu::AddressMode::Repeat => WRAP_MODE_REPEAT,
        wgpu::AddressMode::MirrorRepeat => WRAP_MODE_MIRRORED_REPEAT,
        wgpu::AddressMode::ClampToEdge | wgpu::AddressMode::ClampToBorder => {
            WRAP_MODE_CLAMP_TO_EDGE
        }
    }
}

/// Index into [`Renderer::texture_flag_buffers`]: the texture flags
/// read by the shader.
///
/// Bit 0: [`TEX_FLAG_NEAREST`].
/// Bits 1..=2: one of the `WRAP_MODE_*` constants.
/// Bit 3: [`TEX_FLAG_WHITE_ZERO`] (font atlas only).
fn texture_flags(nearest: bool, wrap_mode: u32, white_zero: bool) -> usize {
    let nearest = if nearest { TEX_FLAG_NEAREST } else { 0 };
    let white = if white_zero { TEX_FLAG_WHITE_ZERO } else { 0 };
    (nearest | (wrap_mode << 1) | white) as usize
}

fn create_sampler(
    options: epaint::textures::TextureOptions,
    device: &wgpu::Device,
) -> wgpu::Sampler {
    let mag_filter = match options.magnification {
        epaint::textures::TextureFilter::Nearest => wgpu::FilterMode::Nearest,
        epaint::textures::TextureFilter::Linear => wgpu::FilterMode::Linear,
    };
    let min_filter = match options.minification {
        epaint::textures::TextureFilter::Nearest => wgpu::FilterMode::Nearest,
        epaint::textures::TextureFilter::Linear => wgpu::FilterMode::Linear,
    };
    let address_mode = match options.wrap_mode {
        epaint::textures::TextureWrapMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
        epaint::textures::TextureWrapMode::Repeat => wgpu::AddressMode::Repeat,
        epaint::textures::TextureWrapMode::MirroredRepeat => wgpu::AddressMode::MirrorRepeat,
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(&format!(
            "egui sampler (mag: {mag_filter:?}, min {min_filter:?})"
        )),
        mag_filter,
        min_filter,
        address_mode_u: address_mode,
        address_mode_v: address_mode,
        ..Default::default()
    })
}

fn create_dynamic_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    profiling::function_scope!();
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("egui_dynamic_buffer"),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        size,
        mapped_at_creation: false,
    })
}

/// A Rect in physical pixel space, used for setting clipping rectangles.
struct ScissorRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl ScissorRect {
    fn new(clip_rect: &epaint::Rect, pixels_per_point: f32, target_size: [u32; 2]) -> Self {
        // Transform clip rect to physical pixels:
        let clip_min_x = pixels_per_point * clip_rect.min.x;
        let clip_min_y = pixels_per_point * clip_rect.min.y;
        let clip_max_x = pixels_per_point * clip_rect.max.x;
        let clip_max_y = pixels_per_point * clip_rect.max.y;

        // Round to integer:
        let clip_min_x = clip_min_x.round() as u32;
        let clip_min_y = clip_min_y.round() as u32;
        let clip_max_x = clip_max_x.round() as u32;
        let clip_max_y = clip_max_y.round() as u32;

        // Clamp:
        let clip_min_x = clip_min_x.clamp(0, target_size[0]);
        let clip_min_y = clip_min_y.clamp(0, target_size[1]);
        let clip_max_x = clip_max_x.clamp(clip_min_x, target_size[0]);
        let clip_max_y = clip_max_y.clamp(clip_min_y, target_size[1]);

        Self {
            x: clip_min_x,
            y: clip_min_y,
            width: clip_max_x - clip_min_x,
            height: clip_max_y - clip_min_y,
        }
    }

    fn pixels(&self) -> Pixels {
        [self.x, self.y, self.x + self.width, self.y + self.height].map(|v| v as i32)
    }

    fn within(self, limit: Option<Pixels>) -> Self {
        let Some(limit) = limit else {
            return self;
        };
        let [left, top, right, bottom] = damage::overlap(self.pixels(), limit);
        Self {
            x: left as u32,
            y: top as u32,
            width: (right - left).max(0) as u32,
            height: (bottom - top).max(0) as u32,
        }
    }
}

fn points(rect: Pixels, pixels_per_point: f32) -> epaint::Rect {
    let [left, top, right, bottom] = rect.map(|v| v as f32 / pixels_per_point);
    epaint::Rect::from_min_max(epaint::pos2(left, top), epaint::pos2(right, bottom))
}

// Compile-time check that `Renderer` is `Send + Sync`.
// Deliberately not a `#[test]`: tests never run on wasm, but `cargo check` does.
// On wasm this only holds with `fragile-send-sync-non-atomic-wasm` and without threads;
// look at the feature flag for an explanation.
#[cfg(any(
    not(target_arch = "wasm32"),
    all(
        feature = "fragile-send-sync-non-atomic-wasm",
        not(target_feature = "atomics")
    ),
))]
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Renderer>();
};
