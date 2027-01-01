#![expect(clippy::unwrap_used)]
#![expect(unsafe_code)]

use core::mem::offset_of;
use core::ops::Range;
use std::{collections::HashMap, sync::Arc};

use egui::{
    emath::Rect,
    epaint::{Mesh, PaintCallbackInfo, Primitive, Vertex},
};
use glow::HasContext as _;

use crate::check_for_gl_error;
use crate::misc_util::{compile_shader, link_program};
use crate::occlude::{self, Pixels};
use crate::shader_version::ShaderVersion;
use crate::vao;

/// Re-exported [`glow::Context`].
pub use glow::Context;

const VERT_SRC: &str = include_str!("shader/vertex.glsl");
const FRAG_SRC: &str = include_str!("shader/fragment.glsl");
const SOLID_VERT_SRC: &str = include_str!("shader/solid_vertex.glsl");
const SOLID_FRAG_SRC: &str = include_str!("shader/solid_fragment.glsl");

trait TextureFilterExt {
    fn glow_code(&self, mipmap: Option<egui::TextureFilter>) -> u32;
}

impl TextureFilterExt for egui::TextureFilter {
    fn glow_code(&self, mipmap: Option<egui::TextureFilter>) -> u32 {
        match (self, mipmap) {
            (Self::Linear, None) => glow::LINEAR,
            (Self::Nearest, None) => glow::NEAREST,
            (Self::Linear, Some(Self::Linear)) => glow::LINEAR_MIPMAP_LINEAR,
            (Self::Nearest, Some(Self::Linear)) => glow::NEAREST_MIPMAP_LINEAR,
            (Self::Linear, Some(Self::Nearest)) => glow::LINEAR_MIPMAP_NEAREST,
            (Self::Nearest, Some(Self::Nearest)) => glow::NEAREST_MIPMAP_NEAREST,
        }
    }
}

trait TextureWrapModeExt {
    fn glow_code(&self) -> u32;
}

impl TextureWrapModeExt for egui::TextureWrapMode {
    fn glow_code(&self) -> u32 {
        match self {
            Self::ClampToEdge => glow::CLAMP_TO_EDGE,
            Self::Repeat => glow::REPEAT,
            Self::MirroredRepeat => glow::MIRRORED_REPEAT,
        }
    }
}

#[derive(Debug)]
pub struct PainterError(String);

impl core::error::Error for PainterError {}

impl core::fmt::Display for PainterError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "OpenGL: {}", self.0)
    }
}

impl From<String> for PainterError {
    #[inline]
    fn from(value: String) -> Self {
        Self(value)
    }
}

static GREYSCALE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Takes this share of the colour, from 0 to 1, out of every mesh from the next frame on, in all windows.
pub fn set_greyscale(amount: f32) {
    GREYSCALE.store(amount.to_bits(), core::sync::atomic::Ordering::Relaxed);
}

/// An OpenGL painter using [`glow`].
///
/// This is responsible for painting egui and managing egui textures.
/// You can access the underlying [`glow::Context`] with [`Self::gl`].
///
/// This struct must be destroyed with [`Painter::destroy`] before dropping, to ensure OpenGL
/// objects have been properly deleted and are not leaked.
///
/// NOTE: all egui viewports share the same painter.
pub struct Painter {
    gl: Arc<glow::Context>,

    max_texture_side: usize,

    program: glow::Program,
    u_screen_size: glow::UniformLocation,
    u_sampler: glow::UniformLocation,
    u_greyscale: glow::UniformLocation,
    u_white_zero: Option<glow::UniformLocation>,
    solid_program: Option<(glow::Program, glow::UniformLocation)>,
    is_software: bool,
    is_webgl_1: bool,
    vao: crate::vao::VertexArrayObject,
    srgb_textures: bool,
    supports_srgb_framebuffer: bool,
    vbo: glow::Buffer,
    element_array_buffer: glow::Buffer,
    vbo_capacity: usize,
    ebo_capacity: usize,
    vertex_staging: Vec<Vertex>,
    index_staging: Vec<u32>,
    frame_occs: Vec<Pixels>,
    job_occ_ranges: Vec<Range<usize>>,
    cull_scratch: occlude::CullScratch,
    culled_verts: Vec<Vertex>,
    culled_idxs: Vec<u32>,
    culled_ranges: Vec<Option<(Range<usize>, Range<usize>)>>,
    active_occs: Vec<Pixels>,
    own_occs: Vec<Pixels>,
    mesh_ranges: Vec<(i32, i32, Range<usize>)>,
    sw_runs: Vec<occlude::SwRun>,

    textures: HashMap<egui::TextureId, glow::Texture>,

    next_native_tex_id: u64,

    /// Stores outdated OpenGL textures that are yet to be deleted
    textures_to_destroy: Vec<glow::Texture>,

    /// Used to make sure we are destroyed correctly.
    destroyed: bool,
}

/// A callback function that can be used to compose an [`egui::PaintCallback`] for custom rendering
/// with [`glow`].
///
/// The callback is passed, the [`egui::PaintCallbackInfo`] and the [`Painter`] which can be used to
/// access the OpenGL context.
///
/// # Example
///
/// See the [`custom3d_glow`](https://github.com/emilk/egui/blob/main/crates/egui_demo_app/src/apps/custom3d_wgpu.rs) demo source for a detailed usage example.
pub struct CallbackFn {
    f: Box<dyn Fn(PaintCallbackInfo, &Painter) + Sync + Send>,
}

impl CallbackFn {
    pub fn new<F: Fn(PaintCallbackInfo, &Painter) + Sync + Send + 'static>(callback: F) -> Self {
        let f = Box::new(callback);
        Self { f }
    }
}

impl Painter {
    /// Create painter.
    ///
    /// Set `pp_fb_extent` to the framebuffer size to enable `sRGB` support on OpenGL ES and WebGL.
    ///
    /// Set `shader_prefix` if you want to turn on shader workaround e.g. `"#define APPLY_BRIGHTENING_GAMMA\n"`
    /// (see <https://github.com/emilk/egui/issues/794>).
    ///
    /// # Errors
    /// will return `Err` below cases
    /// * failed to compile shader
    /// * failed to create postprocess on webgl with `sRGB` support
    /// * failed to create buffer
    pub fn new(
        gl: Arc<glow::Context>,
        shader_prefix: &str,
        shader_version: Option<ShaderVersion>,
        dithering: bool,
    ) -> Result<Self, PainterError> {
        profiling::function_scope!();
        crate::check_for_gl_error_even_in_release!(&gl, "before Painter::new");

        // some useful debug info. all three of them are present in gl 1.1.
        let is_software = unsafe {
            let version = gl.get_parameter_string(glow::VERSION);
            let renderer = gl.get_parameter_string(glow::RENDERER);
            let vendor = gl.get_parameter_string(glow::VENDOR);
            log::debug!(
                "\nopengl version: {version}\nopengl renderer: {renderer}\nopengl vendor: {vendor}"
            );
            let lower = renderer.to_ascii_lowercase();
            lower.contains("llvmpipe")
                || lower.contains("softpipe")
                || lower.contains("swiftshader")
                || lower.contains("microsoft basic render")
        };

        #[cfg(not(target_arch = "wasm32"))]
        if gl.version().major < 2 {
            // this checks on desktop that we are not using opengl 1.1 microsoft sw rendering context.
            // ShaderVersion::get fn will segfault due to SHADING_LANGUAGE_VERSION (added in gl2.0)
            return Err(PainterError("egui_glow requires opengl 2.0+. ".to_owned()));
        }

        let max_texture_side = unsafe { gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) } as usize;
        let shader_version = shader_version.unwrap_or_else(|| ShaderVersion::get(&gl));
        let is_webgl_1 = shader_version == ShaderVersion::Es100;
        let shader_version_declaration = shader_version.version_declaration();
        log::debug!("Shader header: {shader_version_declaration:?}.");

        let supported_extensions = gl.supported_extensions();
        log::trace!("OpenGL extensions: {supported_extensions:?}");
        let srgb_textures = false; // egui wants normal sRGB-unaware textures

        let supports_srgb_framebuffer = !cfg!(target_arch = "wasm32")
            && supported_extensions.iter().any(|extension| {
                // {GL,GLX,WGL}_ARB_framebuffer_sRGB, …
                extension.ends_with("ARB_framebuffer_sRGB")
            });
        log::debug!("SRGB framebuffer Support: {supports_srgb_framebuffer}");

        unsafe {
            let vert = compile_shader(
                &gl,
                glow::VERTEX_SHADER,
                &format!(
                    "{}\n#define NEW_SHADER_INTERFACE {}\n{}\n{}",
                    shader_version_declaration,
                    shader_version.is_new_shader_interface() as i32,
                    shader_prefix,
                    VERT_SRC
                ),
            )?;
            let frag = compile_shader(
                &gl,
                glow::FRAGMENT_SHADER,
                &format!(
                    "{}\n#define NEW_SHADER_INTERFACE {}\n#define DITHERING {}\n#define FAST_WHITE_ZERO {}\n{}\n{}",
                    shader_version_declaration,
                    shader_version.is_new_shader_interface() as i32,
                    dithering as i32,
                    is_software as i32,
                    shader_prefix,
                    FRAG_SRC
                ),
            )?;
            let program = link_program(&gl, [vert, frag].iter())?;
            gl.detach_shader(program, vert);
            gl.detach_shader(program, frag);
            gl.delete_shader(vert);
            gl.delete_shader(frag);
            let u_screen_size = gl.get_uniform_location(program, "u_screen_size").unwrap();
            let u_sampler = gl.get_uniform_location(program, "u_sampler").unwrap();
            let u_greyscale = gl.get_uniform_location(program, "u_greyscale").unwrap();
            let u_white_zero = if is_software {
                gl.get_uniform_location(program, "u_white_zero")
            } else {
                None
            };

            let vbo = gl.create_buffer()?;

            let a_pos_loc = gl.get_attrib_location(program, "a_pos").unwrap();
            let a_tc_loc = gl.get_attrib_location(program, "a_tc").unwrap();
            let a_srgba_loc = gl.get_attrib_location(program, "a_srgba").unwrap();

            let solid_program = if is_software {
                let sv = compile_shader(
                    &gl,
                    glow::VERTEX_SHADER,
                    &format!(
                        "{}\n#define NEW_SHADER_INTERFACE {}\n{}\n{}",
                        shader_version_declaration,
                        shader_version.is_new_shader_interface() as i32,
                        shader_prefix,
                        SOLID_VERT_SRC
                    ),
                )?;
                let sf = compile_shader(
                    &gl,
                    glow::FRAGMENT_SHADER,
                    &format!(
                        "{}\n#define NEW_SHADER_INTERFACE {}\n{}\n{}",
                        shader_version_declaration,
                        shader_version.is_new_shader_interface() as i32,
                        shader_prefix,
                        SOLID_FRAG_SRC
                    ),
                )?;
                let sp = gl.create_program()?;
                gl.attach_shader(sp, sv);
                gl.attach_shader(sp, sf);
                gl.bind_attrib_location(sp, a_pos_loc, "a_pos");
                gl.bind_attrib_location(sp, a_srgba_loc, "a_srgba");
                gl.link_program(sp);
                let ok = gl.get_program_link_status(sp);
                gl.detach_shader(sp, sv);
                gl.detach_shader(sp, sf);
                gl.delete_shader(sv);
                gl.delete_shader(sf);
                if ok {
                    let loc = gl.get_uniform_location(sp, "u_screen_size").unwrap();
                    Some((sp, loc))
                } else {
                    log::warn!("egui_glow solid_program link failed: {}", gl.get_program_info_log(sp));
                    gl.delete_program(sp);
                    None
                }
            } else {
                None
            };

            let stride = core::mem::size_of::<Vertex>() as i32;
            let buffer_infos = vec![
                vao::BufferInfo {
                    location: a_pos_loc,
                    vector_size: 2,
                    data_type: glow::FLOAT,
                    normalized: false,
                    stride,
                    offset: offset_of!(Vertex, pos) as i32,
                },
                vao::BufferInfo {
                    location: a_tc_loc,
                    vector_size: 2,
                    data_type: glow::FLOAT,
                    normalized: false,
                    stride,
                    offset: offset_of!(Vertex, uv) as i32,
                },
                vao::BufferInfo {
                    location: a_srgba_loc,
                    vector_size: 4,
                    data_type: glow::UNSIGNED_BYTE,
                    normalized: false,
                    stride,
                    offset: offset_of!(Vertex, color) as i32,
                },
            ];
            let vao = crate::vao::VertexArrayObject::new(&gl, vbo, buffer_infos);

            let element_array_buffer = gl.create_buffer()?;

            crate::check_for_gl_error_even_in_release!(&gl, "after Painter::new");

            Ok(Self {
                gl,
                max_texture_side,
                program,
                u_screen_size,
                u_sampler,
                u_greyscale,
                u_white_zero,
                solid_program,
                is_software,
                is_webgl_1,
                vao,
                srgb_textures,
                supports_srgb_framebuffer,
                vbo,
                element_array_buffer,
                vbo_capacity: 0,
                ebo_capacity: 0,
                vertex_staging: Vec::with_capacity(4096),
                index_staging: Vec::with_capacity(8192),
                frame_occs: Vec::with_capacity(64),
                job_occ_ranges: Vec::with_capacity(64),
                cull_scratch: occlude::CullScratch::default(),
                culled_verts: Vec::with_capacity(512),
                culled_idxs: Vec::with_capacity(1024),
                culled_ranges: Vec::with_capacity(64),
                active_occs: Vec::with_capacity(occlude::MAX_OCCLUDERS),
                own_occs: Vec::with_capacity(8),
                mesh_ranges: Vec::with_capacity(64),
                sw_runs: Vec::with_capacity(32),
                textures: Default::default(),
                next_native_tex_id: 1 << 32,
                textures_to_destroy: Vec::new(),
                destroyed: false,
            })
        }
    }

    /// Access the shared glow context.
    pub fn gl(&self) -> &Arc<glow::Context> {
        &self.gl
    }

    pub fn max_texture_side(&self) -> usize {
        self.max_texture_side
    }

    /// The framebuffer we use as an intermediate render target,
    /// or `None` if we are painting to the screen framebuffer directly.
    ///
    /// This is the framebuffer that is bound when [`egui::Shape::Callback`] is called,
    /// and is where any callbacks should ultimately render onto.
    ///
    /// So if in a [`egui::Shape::Callback`] you need to use an offscreen FBO, you should
    /// then restore to this afterwards with
    /// `gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());`
    #[expect(clippy::unused_self)]
    pub fn intermediate_fbo(&self) -> Option<glow::Framebuffer> {
        // We don't currently ever render to an offscreen buffer,
        // but we may want to start to in order to do anti-aliasing on web, for instance.
        None
    }

    unsafe fn prepare_painting(
        &mut self,
        [width_in_pixels, height_in_pixels]: [u32; 2],
        pixels_per_point: f32,
    ) {
        unsafe {
            self.gl.enable(glow::SCISSOR_TEST);
            // egui outputs mesh in both winding orders
            self.gl.disable(glow::CULL_FACE);
            self.gl.disable(glow::DEPTH_TEST);

            self.gl.color_mask(true, true, true, true);

            self.gl.enable(glow::BLEND);
            self.gl
                .blend_equation_separate(glow::FUNC_ADD, glow::FUNC_ADD);
            self.gl.blend_func_separate(
                // egui outputs colors with premultiplied alpha:
                glow::ONE,
                glow::ONE_MINUS_SRC_ALPHA,
                // Less important, but this is technically the correct alpha blend function
                // when you want to make use of the framebuffer alpha (for screenshots, compositing, etc).
                glow::ONE_MINUS_DST_ALPHA,
                glow::ONE,
            );

            if self.supports_srgb_framebuffer {
                self.gl.disable(glow::FRAMEBUFFER_SRGB);
                check_for_gl_error!(&self.gl, "FRAMEBUFFER_SRGB");
            }

            let width_in_points = width_in_pixels as f32 / pixels_per_point;
            let height_in_points = height_in_pixels as f32 / pixels_per_point;

            self.gl
                .viewport(0, 0, width_in_pixels as i32, height_in_pixels as i32);
            self.gl.use_program(Some(self.program));

            self.gl
                .uniform_2_f32(Some(&self.u_screen_size), width_in_points, height_in_points);
            self.gl.uniform_1_i32(Some(&self.u_sampler), 0);
            let greyscale = GREYSCALE.load(core::sync::atomic::Ordering::Relaxed);
            self.gl.uniform_1_f32(Some(&self.u_greyscale), f32::from_bits(greyscale));
            self.gl.active_texture(glow::TEXTURE0);

            self.vao.bind(&self.gl);
            self.gl
                .bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.element_array_buffer));
        }

        check_for_gl_error!(&self.gl, "prepare_painting");
    }

    pub fn clear(&self, screen_size_in_pixels: [u32; 2], clear_color: [f32; 4]) {
        clear(&self.gl, screen_size_in_pixels, clear_color);
    }

    /// You are expected to have cleared the color buffer before calling this.
    pub fn paint_and_update_textures(
        &mut self,
        screen_size_px: [u32; 2],
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
        textures_delta: &mut egui::TexturesDelta,
    ) {
        profiling::function_scope!();

        #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
        for (id, image_deltas) in textures_delta.set.drain() {
            for image_delta in image_deltas {
                self.set_texture(id, &image_delta);
            }
        }

        self.paint_primitives(screen_size_px, pixels_per_point, clipped_primitives);

        #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
        for id in textures_delta.free.drain() {
            self.free_texture(id);
        }
    }

    /// Main entry-point for painting a frame.
    ///
    /// You should call `target.clear_color(..)` before
    /// and `target.finish()` after this.
    ///
    /// The following OpenGL features will be set:
    /// - Scissor test will be enabled
    /// - Cull face will be disabled
    /// - Blend will be enabled
    ///
    /// The scissor area and blend parameters will be changed.
    ///
    /// As well as this, the following objects will be unset:
    /// - Vertex Buffer
    /// - Element Buffer
    /// - Texture (and active texture will be set to 0)
    /// - Program
    ///
    /// Please be mindful of these effects when integrating into your program, and also be mindful
    /// of the effects your program might have on this code. Look at the source if in doubt.
    pub fn paint_primitives(
        &mut self,
        screen_size_px: [u32; 2],
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
    ) {
        profiling::function_scope!();
        self.assert_not_destroyed();

        let mesh_count = clipped_primitives
            .iter()
            .filter(|p| matches!(p.primitive, Primitive::Mesh(_)))
            .count();

        // Back-to-front geometry-level occlusion culling across all meshes in the frame.
        self.frame_occs.clear();
        self.job_occ_ranges.clear();
        self.job_occ_ranges.resize(clipped_primitives.len(), 0..0);
        self.culled_verts.clear();
        self.culled_idxs.clear();
        self.culled_ranges.clear();
        self.culled_ranges.resize(mesh_count, None);
        self.active_occs.clear();
        self.sw_runs.clear();
        {
            let max_scan = if self.is_software { 1536 } else { 384 };
            let mut mesh_idx = mesh_count;
            for (i, egui::ClippedPrimitive { clip_rect, primitive }) in
                clipped_primitives.iter().enumerate().rev()
            {
                let clip_px = clip_rect_pixels(screen_size_px, pixels_per_point, *clip_rect);
                match primitive {
                    Primitive::Mesh(mesh) => {
                        mesh_idx -= 1;
                        if occlude::is_empty(clip_px) {
                            continue;
                        }
                        if !self.active_occs.is_empty() {
                            let start = self.frame_occs.len();
                            self.frame_occs.extend_from_slice(&self.active_occs);
                            self.job_occ_ranges[i] = start..self.frame_occs.len();
                        }
                        self.own_occs.clear();
                        self.culled_ranges[mesh_idx] = occlude::cull_mesh_geometry_into(
                            &mesh.vertices,
                            &mesh.indices,
                            mesh.texture_id,
                            pixels_per_point,
                            clip_px,
                            max_scan,
                            &self.active_occs,
                            &mut self.own_occs,
                            &mut self.cull_scratch,
                            &mut self.culled_verts,
                            &mut self.culled_idxs,
                        );
                        for &occ in &self.own_occs {
                            occlude::push_occluder(&mut self.active_occs, occ);
                        }
                    }
                    Primitive::Callback(_) | Primitive::Clear(_) => {
                        self.active_occs.clear();
                    }
                }
            }
        }

        // Pack all surviving meshes into a single VBO + single EBO upload per frame (rebased indices).
        let greyscale = f32::from_bits(GREYSCALE.load(core::sync::atomic::Ordering::Relaxed));
        let use_solid_sw = self.solid_program.is_some() && greyscale == 0.0;
        self.vertex_staging.clear();
        self.index_staging.clear();
        self.mesh_ranges.clear();
        {
            let mut m = 0usize;
            for egui::ClippedPrimitive { clip_rect, primitive } in clipped_primitives {
                if let Primitive::Mesh(mesh) = primitive {
                    let clip_px = clip_rect_pixels(screen_size_px, pixels_per_point, *clip_rect);
                    let (verts, idxs): (&[Vertex], &[u32]) = match &self.culled_ranges[m] {
                        Some((vr, ir)) => (
                            &self.culled_verts[vr.clone()],
                            &self.culled_idxs[ir.clone()],
                        ),
                        None => (mesh.vertices.as_slice(), mesh.indices.as_slice()),
                    };
                    if occlude::is_empty(clip_px) || idxs.is_empty() || verts.is_empty() {
                        self.mesh_ranges.push((0, 0, 0..0));
                    } else {
                        let base_vertex = self.vertex_staging.len() as u32;
                        let first_index = self.index_staging.len() as i32;
                        let sw_runs = if use_solid_sw
                            && mesh.texture_id == egui::TextureId::Managed(0)
                        {
                            let start = self.sw_runs.len();
                            occlude::scan_sw_solid_runs(
                                verts,
                                idxs,
                                mesh.texture_id,
                                pixels_per_point,
                                &mut self.sw_runs,
                            );
                            if self.sw_runs[start..].iter().any(|r| r.solid) {
                                start..self.sw_runs.len()
                            } else {
                                self.sw_runs.truncate(start);
                                0..0
                            }
                        } else {
                            0..0
                        };
                        self.vertex_staging.extend_from_slice(verts);
                        self.index_staging
                            .extend(idxs.iter().map(|&idx| idx + base_vertex));
                        self.mesh_ranges.push((first_index, idxs.len() as i32, sw_runs));
                    }
                    m += 1;
                }
            }
        }

        unsafe { self.prepare_painting(screen_size_px, pixels_per_point) };

        let width_in_points = screen_size_px[0] as f32 / pixels_per_point;
        let height_in_points = screen_size_px[1] as f32 / pixels_per_point;
        let mut solid_uniform_set = false;
        let mut solid_active = false;

        if !self.vertex_staging.is_empty() && !self.index_staging.is_empty() {
            let v_bytes: &[u8] = bytemuck::cast_slice(&self.vertex_staging);
            let i_bytes: &[u8] = bytemuck::cast_slice(&self.index_staging);
            unsafe {
                self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
                if v_bytes.len() <= self.vbo_capacity {
                    self.gl.buffer_data_size(
                        glow::ARRAY_BUFFER,
                        self.vbo_capacity as i32,
                        glow::STREAM_DRAW,
                    );
                    self.gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, v_bytes);
                } else {
                    self.vbo_capacity = v_bytes.len().next_power_of_two();
                    self.gl.buffer_data_size(
                        glow::ARRAY_BUFFER,
                        self.vbo_capacity as i32,
                        glow::STREAM_DRAW,
                    );
                    self.gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, v_bytes);
                }

                self.gl
                    .bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.element_array_buffer));
                if i_bytes.len() <= self.ebo_capacity {
                    self.gl.buffer_data_size(
                        glow::ELEMENT_ARRAY_BUFFER,
                        self.ebo_capacity as i32,
                        glow::STREAM_DRAW,
                    );
                    self.gl
                        .buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, 0, i_bytes);
                } else {
                    self.ebo_capacity = i_bytes.len().next_power_of_two();
                    self.gl.buffer_data_size(
                        glow::ELEMENT_ARRAY_BUFFER,
                        self.ebo_capacity as i32,
                        glow::STREAM_DRAW,
                    );
                    self.gl
                        .buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, 0, i_bytes);
                }
            }
        }

        let mut cur_texture: Option<glow::Texture> = None;
        let mut cur_scissor: Option<Pixels> = None;
        let mut cur_white_zero: Option<bool> = None;
        let mut mesh_idx = 0usize;

        for (i, egui::ClippedPrimitive { clip_rect, primitive }) in
            clipped_primitives.iter().enumerate()
        {
            let clip_px = clip_rect_pixels(screen_size_px, pixels_per_point, *clip_rect);

            match primitive {
                Primitive::Mesh(mesh) => {
                    let (first_index, index_count, ref sw_runs) = self.mesh_ranges[mesh_idx];
                    let sw_runs = sw_runs.clone();
                    mesh_idx += 1;
                    if index_count == 0 || occlude::is_empty(clip_px) {
                        continue;
                    }
                    let Some(texture) = self.texture(mesh.texture_id) else {
                        log::warn!("Failed to find texture {:?}", mesh.texture_id);
                        continue;
                    };
                    let occs = &self.frame_occs[self.job_occ_ranges[i].clone()];
                    if occlude::is_fully_occluded(clip_px, occs) {
                        continue;
                    }
                    unsafe {
                        if cur_scissor != Some(clip_px) {
                            cur_scissor = Some(clip_px);
                            apply_scissor(&self.gl, screen_size_px[1], clip_px);
                        }
                        if use_solid_sw && !sw_runs.is_empty() {
                            let (solid_prog, solid_u_screen) = self.solid_program.as_ref().unwrap();
                            for run in &self.sw_runs[sw_runs] {
                                if run.solid {
                                    if !solid_active {
                                        self.gl.use_program(Some(*solid_prog));
                                        self.gl.disable(glow::BLEND);
                                        if !solid_uniform_set {
                                            self.gl.uniform_2_f32(
                                                Some(solid_u_screen),
                                                width_in_points,
                                                height_in_points,
                                            );
                                            solid_uniform_set = true;
                                        }
                                        solid_active = true;
                                    }
                                } else {
                                    if solid_active {
                                        self.gl.use_program(Some(self.program));
                                        self.gl.enable(glow::BLEND);
                                        solid_active = false;
                                    }
                                    if cur_texture != Some(texture) {
                                        cur_texture = Some(texture);
                                        self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                                    }
                                    if let Some(loc) = &self.u_white_zero {
                                        let is_atlas = mesh.texture_id == egui::TextureId::Managed(0);
                                        if cur_white_zero != Some(is_atlas) {
                                            cur_white_zero = Some(is_atlas);
                                            self.gl.uniform_1_f32(
                                                Some(loc),
                                                if is_atlas { 1.0 } else { 0.0 },
                                            );
                                        }
                                    }
                                }
                                let byte_offset = (first_index + run.indices.start as i32)
                                    * core::mem::size_of::<u32>() as i32;
                                let count = (run.indices.end - run.indices.start) as i32;
                                self.gl.draw_elements(
                                    glow::TRIANGLES,
                                    count,
                                    glow::UNSIGNED_INT,
                                    byte_offset,
                                );
                            }
                        } else {
                            if solid_active {
                                self.gl.use_program(Some(self.program));
                                self.gl.enable(glow::BLEND);
                                solid_active = false;
                            }
                            if cur_texture != Some(texture) {
                                cur_texture = Some(texture);
                                self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                            }
                            if let Some(loc) = &self.u_white_zero {
                                let is_atlas = mesh.texture_id == egui::TextureId::Managed(0);
                                if cur_white_zero != Some(is_atlas) {
                                    cur_white_zero = Some(is_atlas);
                                    self.gl.uniform_1_f32(
                                        Some(loc),
                                        if is_atlas { 1.0 } else { 0.0 },
                                    );
                                }
                            }
                            let byte_offset = first_index * core::mem::size_of::<u32>() as i32;
                            self.gl.draw_elements(
                                glow::TRIANGLES,
                                index_count,
                                glow::UNSIGNED_INT,
                                byte_offset,
                            );
                        }
                    }
                    check_for_gl_error!(&self.gl, "paint_mesh");
                }
                Primitive::Clear(rect) => {
                    let clear_px =
                        clip_rect_pixels(screen_size_px, pixels_per_point, clip_rect.intersect(*rect));
                    if !occlude::is_empty(clear_px) {
                        unsafe {
                            if cur_scissor != Some(clear_px) {
                                cur_scissor = Some(clear_px);
                                apply_scissor(&self.gl, screen_size_px[1], clear_px);
                            }
                            self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
                            self.gl.clear(glow::COLOR_BUFFER_BIT);
                        }
                    }
                }
                Primitive::Callback(callback) => {
                    if callback.rect.is_positive() {
                        profiling::scope!("callback");
                        if solid_active {
                            unsafe {
                                self.gl.use_program(Some(self.program));
                                self.gl.enable(glow::BLEND);
                            }
                            solid_active = false;
                        }

                        if cur_scissor != Some(clip_px) {
                            cur_scissor = Some(clip_px);
                            unsafe { apply_scissor(&self.gl, screen_size_px[1], clip_px) };
                        }

                        let info = egui::PaintCallbackInfo {
                            viewport: callback.rect,
                            clip_rect: *clip_rect,
                            pixels_per_point,
                            screen_size_px,
                        };

                        let viewport_px = info.viewport_in_pixels();
                        unsafe {
                            self.gl.viewport(
                                viewport_px.left_px,
                                viewport_px.from_bottom_px,
                                viewport_px.width_px,
                                viewport_px.height_px,
                            );
                        }

                        if let Some(callback) = callback.callback.downcast_ref::<CallbackFn>() {
                            (callback.f)(info, self);
                        } else {
                            log::warn!(
                                "Warning: Unsupported render callback. Expected egui_glow::CallbackFn"
                            );
                        }

                        check_for_gl_error!(&self.gl, "callback");

                        // Restore state:
                        unsafe { self.prepare_painting(screen_size_px, pixels_per_point) };
                        cur_texture = None;
                        cur_scissor = None;
                        cur_white_zero = None;
                        solid_active = false;
                    }
                }
            }
        }

        unsafe {
            if solid_active {
                self.gl.use_program(Some(self.program));
                self.gl.enable(glow::BLEND);
            }
            self.vao.unbind(&self.gl);
            self.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);

            self.gl.disable(glow::SCISSOR_TEST);

            check_for_gl_error!(&self.gl, "painting");
        }
    }

    // ------------------------------------------------------------------------

    pub fn set_texture(&mut self, tex_id: egui::TextureId, delta: &egui::epaint::ImageDelta) {
        profiling::function_scope!();

        self.assert_not_destroyed();

        let glow_texture = *self
            .textures
            .entry(tex_id)
            .or_insert_with(|| unsafe { self.gl.create_texture().unwrap() });
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(glow_texture));
        }

        match &delta.image {
            egui::ImageData::Color(image) => {
                let data: &[u8] = bytemuck::cast_slice(image.pixels());
                self.upload_texture_srgb(delta.pos, image.resolution(), delta.options, data);
            }
        }
    }

    fn upload_texture_srgb(
        &mut self,
        pos: Option<[usize; 2]>,
        [w, h]: [usize; 2],
        options: egui::TextureOptions,
        data: &[u8],
    ) {
        profiling::function_scope!();
        assert_eq!(
            data.len(),
            w * h * 4,
            "Mismatch between texture size and texel count, by {}",
            data.len() % (w * h * 4)
        );
        assert!(
            w <= self.max_texture_side && h <= self.max_texture_side,
            "Got a texture image of size {}x{}, but the maximum supported texture side is only {}",
            w,
            h,
            self.max_texture_side
        );

        unsafe {
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                options.magnification.glow_code(None) as i32,
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                options.minification.glow_code(options.mipmap_mode) as i32,
            );

            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                options.wrap_mode.glow_code() as i32,
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                options.wrap_mode.glow_code() as i32,
            );
            check_for_gl_error!(&self.gl, "tex_parameter");

            let (internal_format, src_format) = if self.is_webgl_1 {
                let format = if self.srgb_textures {
                    glow::SRGB_ALPHA
                } else {
                    glow::RGBA
                };
                (format, format)
            } else if self.srgb_textures {
                (glow::SRGB8_ALPHA8, glow::RGBA)
            } else {
                (glow::RGBA8, glow::RGBA)
            };

            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);

            let level = 0;
            if let Some([x, y]) = pos {
                profiling::scope!("gl.tex_sub_image_2d");
                self.gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    level,
                    x as _,
                    y as _,
                    w as _,
                    h as _,
                    src_format,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(data)),
                );
                check_for_gl_error!(&self.gl, "tex_sub_image_2d");
            } else {
                let border = 0;
                profiling::scope!("gl.tex_image_2d");
                self.gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    level,
                    internal_format as _,
                    w as _,
                    h as _,
                    border,
                    src_format,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(data)),
                );
                check_for_gl_error!(&self.gl, "tex_image_2d");
            }

            if options.mipmap_mode.is_some() {
                self.gl.generate_mipmap(glow::TEXTURE_2D);
                check_for_gl_error!(&self.gl, "generate_mipmap");
            }
        }
    }

    pub fn free_texture(&mut self, tex_id: egui::TextureId) {
        if let Some(old_tex) = self.textures.remove(&tex_id) {
            unsafe { self.gl.delete_texture(old_tex) };
        }
    }

    /// Get the [`glow::Texture`] bound to a [`egui::TextureId`].
    pub fn texture(&self, texture_id: egui::TextureId) -> Option<glow::Texture> {
        self.textures.get(&texture_id).copied()
    }

    pub fn register_native_texture(&mut self, native: glow::Texture) -> egui::TextureId {
        self.assert_not_destroyed();
        let id = egui::TextureId::User(self.next_native_tex_id);
        self.next_native_tex_id += 1;
        self.textures.insert(id, native);
        id
    }

    pub fn replace_native_texture(&mut self, id: egui::TextureId, replacing: glow::Texture) {
        if let Some(old_tex) = self.textures.insert(id, replacing) {
            self.textures_to_destroy.push(old_tex);
        }
    }

    pub fn read_screen_rgba(&self, [w, h]: [u32; 2]) -> egui::ColorImage {
        profiling::function_scope!();

        let mut pixels = vec![0_u8; (w * h * 4) as usize];
        unsafe {
            self.gl.read_pixels(
                0,
                0,
                w as _,
                h as _,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        let mut flipped = Vec::with_capacity((w * h * 4) as usize);
        for row in pixels.chunks_exact((w * 4) as usize).rev() {
            flipped.extend_from_slice(bytemuck::cast_slice(row));
        }
        egui::ColorImage::new([w as usize, h as usize], flipped)
    }

    pub fn read_screen_rgb(&self, [w, h]: [u32; 2]) -> Vec<u8> {
        profiling::function_scope!();
        let mut pixels = vec![0_u8; (w * h * 3) as usize];
        unsafe {
            self.gl.read_pixels(
                0,
                0,
                w as _,
                h as _,
                glow::RGB,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        pixels
    }

    unsafe fn destroy_gl(&self) {
        unsafe {
            self.gl.delete_program(self.program);
            if let Some((sp, _)) = self.solid_program {
                self.gl.delete_program(sp);
            }
            #[expect(clippy::iter_over_hash_type)]
            for tex in self.textures.values() {
                self.gl.delete_texture(*tex);
            }
            self.gl.delete_buffer(self.vbo);
            self.gl.delete_buffer(self.element_array_buffer);
            for t in &self.textures_to_destroy {
                self.gl.delete_texture(*t);
            }
        }
    }

    /// This function must be called before [`Painter`] is dropped, as [`Painter`] has some OpenGL objects
    /// that should be deleted.
    pub fn destroy(&mut self) {
        if !self.destroyed {
            unsafe {
                self.destroy_gl();
            }
            self.destroyed = true;
        }
    }

    fn assert_not_destroyed(&self) {
        assert!(!self.destroyed, "the egui glow has already been destroyed!");
    }
}

pub fn clear(gl: &glow::Context, screen_size_in_pixels: [u32; 2], clear_color: [f32; 4]) {
    profiling::function_scope!();
    unsafe {
        gl.disable(glow::SCISSOR_TEST);

        gl.viewport(
            0,
            0,
            screen_size_in_pixels[0] as i32,
            screen_size_in_pixels[1] as i32,
        );
        gl.clear_color(
            clear_color[0],
            clear_color[1],
            clear_color[2],
            clear_color[3],
        );
        gl.clear(glow::COLOR_BUFFER_BIT);
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        if !self.destroyed {
            log::warn!(
                "You forgot to call destroy() on the egui glow painter. Resources will leak!"
            );
        }
    }
}

fn clip_rect_pixels(
    [width_px, height_px]: [u32; 2],
    pixels_per_point: f32,
    clip_rect: Rect,
) -> Pixels {
    let clip_min_x = (pixels_per_point * clip_rect.min.x).round() as i32;
    let clip_min_y = (pixels_per_point * clip_rect.min.y).round() as i32;
    let clip_max_x = (pixels_per_point * clip_rect.max.x).round() as i32;
    let clip_max_y = (pixels_per_point * clip_rect.max.y).round() as i32;

    let clip_min_x = clip_min_x.clamp(0, width_px as i32);
    let clip_min_y = clip_min_y.clamp(0, height_px as i32);
    let clip_max_x = clip_max_x.clamp(clip_min_x, width_px as i32);
    let clip_max_y = clip_max_y.clamp(clip_min_y, height_px as i32);

    [clip_min_x, clip_min_y, clip_max_x, clip_max_y]
}

unsafe fn apply_scissor(gl: &glow::Context, height_px: u32, rect: Pixels) {
    unsafe {
        gl.scissor(
            rect[0],
            height_px as i32 - rect[3],
            rect[2] - rect[0],
            rect[3] - rect[1],
        );
    }
}
