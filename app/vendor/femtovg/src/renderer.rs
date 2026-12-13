//! Module containing renderer implementations.

use imgref::ImgVec;
use rgb::RGBA8;

use crate::{
    geometry::Position, paint::GlyphTexture, Color, CompositeOperationState, ErrorKind, FillRule, ImageFilter, ImageId,
    ImageInfo, ImageSource, ImageStore,
};

mod opengl;
pub use opengl::OpenGl;

#[cfg(feature = "wgpu")]
mod wgpu;
#[cfg(feature = "wgpu")]
pub use wgpu::WGPURenderer;

mod void;
pub use void::Void;

mod params;
pub(crate) use params::Params;

/// Represents a drawable object.
#[derive(Copy, Clone, Default, Debug)]
pub struct Drawable {
    pub(crate) fill_verts: Option<(usize, usize)>,
    pub(crate) stroke_verts: Option<(usize, usize)>,
}

/// Inline Z-order sub-rect Liquid Glass rendering parameters (PortCanvas v0.9.0).
#[derive(Copy, Clone, Debug)]
pub struct LiquidGlassCommand {
    /// Widget bounding rectangle in top-left physical screen pixels (excluding shadow_pad).
    pub rect_phys: [f32; 4],
    /// Widget logical dimensions (width, height) in logical px.
    pub logical_size: [f32; 2],
    /// DPI scale factor (physical px per logical px).
    pub dpi_scale: f32,
    /// Logical corner radius.
    pub corner_radius: f32,
    /// Logical outer shadow padding on each side.
    pub shadow_pad: f32,
    /// Analytical 3-layer elevation tier (0.0 = off, 1.0 = L1 shell, 1.6 = L2 crystal,
    /// 2.4 = L3 floating dock, 2.8 = L3+ popover/menu/tooltip, 3.8 = L4 modal).
    pub shadow_elevation: f32,
    /// Opacity 0.0 (crystal clear) .. 1.0 (solid).
    pub opacity: f32,
    /// Quality tier: 0 = Performance, 1 = Balanced, 2 = Full.
    pub quality: i32,
    /// 0 = Wallpaper/Video, 1 = LiveUI/Scrolling content readability guardrail.
    pub backdrop_kind: i32,
    /// Surface material profile: 0 = dense workbench shell (full 0..1 slider range),
    /// 1 = standalone card / raised overlay (0..1 controller mapped once to 0..0.50 optical range,
    /// fixed 50% controller -> 0.5442 light / 0.5849 dark automatic tint).
    pub surface_mode: i32,
    /// 1.0 resting, >1.0 when pressed/sliding for iOS 26/27 convex droplet swell.
    pub press_boost: f32,
    /// 0.0 resting .. 1.0 active press/slide morph (clears blur/frost & boosts crystal magnification).
    pub clarity_morph: f32,
    /// Subtle grazing-rim RGB chromatic dispersion (0.0 resting, ~0.065 during active tab morph).
    pub dispersion: f32,
    /// Theme tint RGB [0..1].
    pub tint: [f32; 3],
    /// Global alpha multiplier from parent Slint opacity layers.
    pub global_alpha: f32,
    /// A/B toggle for PortCanvas v0.8.6 legacy optical shader comparison.
    pub legacy_v086: bool,
    /// Optional physical top-left clip scissor [x, y, w, h] if active.
    pub clip_phys: Option<[f32; 4]>,
    /// Optional local logical cutout [cx, cy, w, h, radius, alpha] relative to this surface's
    /// top-left corner, so an active sliding inner crystal bubble samples 100% raw sharp
    /// background instead of double-refracted / pre-blurred outer bar glass (zero extra passes!).
    pub cutout_local: Option<[f32; 6]>,
    /// Backdrop cache channel: 0 = live dynamic capture, 1 = shared full-window wallpaper cache,
    /// 2 = settled secondary overlay sub-rect cache.
    pub cache_slot: u8,
    /// Content revision key for cached backdrop channels (0 disables caching).
    pub backdrop_cache_key: u64,
    /// Whether to arm GL_TIME_ELAPSED GPU timer queries (enable in lab/profiler; disable in app for zero stalls).
    pub measure_gpu_time: bool,
    /// Optional parent render target to capture the backdrop from when rendering inside a
    /// transient offscreen layer (such as Slint's `Opacity::need_layer` during popup fade-in/out).
    pub read_target: Option<RenderTarget>,
    /// Cumulative physical pixel offset `[dx, dy]` mapping current target coords into `read_target`.
    pub read_offset: [f32; 2],
    /// Whether foreground text rendered over this surface currently uses light/white ink (`true`)
    /// vs dark charcoal ink (`false`), so a capture-failure fallback panel guarantees WCAG AAA contrast
    /// starting on the very first failed frame.
    pub ink_is_light: bool,
}

/// Telemetry counters for inline Liquid Glass passes (read-only diagnostics).
#[derive(Copy, Clone, Debug, Default)]
pub struct LiquidGlassStats {
    /// Latest measured GPU duration in microseconds covering inline Liquid Glass passes.
    pub last_gpu_us: f64,
    /// Number of local Dual-Kawase blur passes executed in the latest frame.
    pub frame_blur_passes: u64,
    /// Number of inline Liquid Glass surfaces rendered in the latest frame.
    pub frame_surface_passes: u64,
    /// Cumulative blur passes across the engine lifetime.
    pub total_blur_passes: u64,
    /// Cumulative surface passes across the engine lifetime.
    pub total_surface_passes: u64,
    /// Total captured sub-rect pixels in the latest frame.
    pub frame_capture_pixels: u64,
    /// Total drawn glass+shadow pixels in the latest frame.
    pub frame_draw_pixels: u64,
}

/// Defines different types of commands that can be executed by the renderer.
#[derive(Debug)]
pub enum CommandType {
    /// Set the render target (screen or image).
    SetRenderTarget(RenderTarget),
    /// Clear a rectangle with the specified color.
    ClearRect {
        /// Color to fill the rectangle with.
        color: Color,
    },
    /// Fill a convex shape.
    ConvexFill {
        /// Rendering parameters for the fill operation.
        params: Params,
    },
    /// Fill a concave shape.
    ConcaveFill {
        /// Rendering parameters for the stencil operation.
        stencil_params: Params,
        /// Rendering parameters for the fill operation.
        fill_params: Params,
    },
    /// Stroke a shape.
    Stroke {
        /// Rendering parameters for the stroke operation.
        params: Params,
    },
    /// Stroke a shape using stencil.
    StencilStroke {
        /// Rendering parameters for the first stroke operation.
        params1: Params,
        /// Rendering parameters for the second stroke operation.
        params2: Params,
    },
    /// Render triangles.
    Triangles {
        /// Rendering parameters for the triangle operation.
        params: Params,
    },
    /// Render a filtered image.
    RenderFilteredImage {
        /// ID of the target image.
        target_image: ImageId,
        /// Image filter to apply.
        filter: ImageFilter,
    },
    /// Inline Z-order sub-rect Liquid Glass capture, local blur, and physical optical composite.
    LiquidGlass(LiquidGlassCommand),
}

/// Represents a command that can be executed by the renderer.
#[derive(Debug)]
pub struct Command {
    pub(crate) cmd_type: CommandType,
    pub(crate) drawables: Vec<Drawable>,
    pub(crate) triangles_verts: Option<(usize, usize)>,
    pub(crate) image: Option<ImageId>,
    pub(crate) glyph_texture: GlyphTexture,
    pub(crate) fill_rule: FillRule,
    pub(crate) composite_operation: CompositeOperationState,
}

impl Command {
    /// Creates a new command with the specified command type.
    pub fn new(flavor: CommandType) -> Self {
        Self {
            cmd_type: flavor,
            drawables: Vec::new(),
            triangles_verts: None,
            image: None,
            glyph_texture: GlyphTexture::default(),
            fill_rule: FillRule::default(),
            composite_operation: CompositeOperationState::default(),
        }
    }
}

/// Represents different render targets (screen or image).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RenderTarget {
    /// Render to the screen.
    Screen,
    /// Render to a specific image.
    Image(ImageId),
}

/// The main renderer trait that the [Canvas](../struct.Canvas.html) draws to.
pub trait Renderer {
    /// Associated image type.
    type Image;

    /// Associated native texture type.
    type NativeTexture;

    /// Associated surface type.
    type Surface;

    /// Associated type to hold commands created via `flush_to_surface`.
    type CommandBuffer;

    /// Set the size of the renderer.
    fn set_size(&mut self, width: u32, height: u32, dpi: f32);

    /// Render the specified commands.
    fn render(
        &mut self,
        surface: &Self::Surface,
        images: &mut ImageStore<Self::Image>,
        verts: &[Vertex],
        commands: Vec<Command>,
    ) -> Self::CommandBuffer;

    /// Allocate a new image with the specified image info.
    fn alloc_image(&mut self, info: ImageInfo) -> Result<Self::Image, ErrorKind>;

    /// Create a new image from a native texture.
    fn create_image_from_native_texture(
        &mut self,
        native_texture: Self::NativeTexture,
        info: ImageInfo,
    ) -> Result<Self::Image, ErrorKind>;

    /// Update an image with new data.
    fn update_image(&mut self, image: &mut Self::Image, data: ImageSource, x: usize, y: usize)
        -> Result<(), ErrorKind>;

    /// Get the native texture associated with an image (default implementation returns an error).
    #[allow(unused_variables)]
    fn get_native_texture(&self, image: &Self::Image) -> Result<Self::NativeTexture, ErrorKind> {
        Err(ErrorKind::UnsupportedImageFormat)
    }

    /// Delete an image.
    fn delete_image(&mut self, image: Self::Image, image_id: ImageId);

    /// Take a screenshot of the current render target.
    fn screenshot(&mut self) -> Result<ImgVec<RGBA8>, ErrorKind>;

    /// Probe and lazily initialize inline Liquid Glass GPU support on the active graphics context.
    fn probe_liquid_glass(&mut self) -> Result<(), String> {
        Err("Renderer does not support OpenGL Liquid Glass".to_owned())
    }

    /// Immediately release cached GPU textures owned by the inline Liquid Glass engine while
    /// the graphics context is current (no-op for backends without inline Liquid Glass).
    fn reclaim_liquid_glass_caches(&mut self) {}
}

/// Marker trait for renderers that don't have a surface.
pub trait SurfacelessRenderer: Renderer {
    /// Render the specified commands.
    fn render_surfaceless(&mut self, images: &mut ImageStore<Self::Image>, verts: &[Vertex], commands: Vec<Command>);
}

use bytemuck::{Pod, Zeroable};

/// Vertex struct for specifying triangle geometry.
#[derive(Copy, Clone, Debug, PartialEq, PartialOrd, Default, Pod, Zeroable)]
#[repr(C)]
pub struct Vertex {
    /// X-coordinate of the vertex.
    pub x: f32,
    /// Y-coordinate of the vertex.
    pub y: f32,
    /// U-coordinate of the vertex (for texture mapping).
    pub u: f32,
    /// V-coordinate of the vertex (for texture mapping).
    pub v: f32,
}

impl Vertex {
    pub(crate) fn pos(position: Position, u: f32, v: f32) -> Self {
        let Position { x, y } = position;
        Self { x, y, u, v }
    }

    /// Create a new vertex with the specified coordinates.
    pub fn new(x: f32, y: f32, u: f32, v: f32) -> Self {
        Self { x, y, u, v }
    }

    /// Set the coordinates of the vertex.
    pub fn set(&mut self, x: f32, y: f32, u: f32, v: f32) {
        *self = Self { x, y, u, v };
    }
}

/// Represents different types of shaders used by the renderer.
///
/// The default value is `FillGradient`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Default)]
pub enum ShaderType {
    /// Fill gradient shader.
    #[default]
    FillGradient,
    /// Fill image shader.
    FillImage,
    /// Stencil shader.
    Stencil,
    /// Fill image gradient shader.
    FillImageGradient,
    /// Filter image shader.
    FilterImage,
    /// Fill color shader.
    FillColor,
    /// Texture copy unclipped shader.
    TextureCopyUnclipped,
    /// Fill color shader without clipping, used for `clear_rect()`
    FillColorUnclipped,
    /// Fill conic gradient shader.
    FillGradientConic,
    /// Fill image conic gradient shader.
    FillImageGradientConic,
}

impl ShaderType {
    /// Convert the shader type to a u8 value.
    pub fn to_u8(self) -> u8 {
        match self {
            Self::FillGradient => 0,
            Self::FillImage => 1,
            Self::Stencil => 2,
            Self::FillImageGradient => 3,
            Self::FilterImage => 4,
            Self::FillColor => 5,
            Self::TextureCopyUnclipped => 6,
            Self::FillColorUnclipped => 7,
            Self::FillGradientConic => 8,
            Self::FillImageGradientConic => 9,
        }
    }

    /// Convert the shader type to a f32 value.
    pub fn to_f32(self) -> f32 {
        self.to_u8() as f32
    }
}
