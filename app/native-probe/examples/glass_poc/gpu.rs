//! Minimal GPU backdrop texture uploader + one-shot backbuffer PNG capture for `glass_poc`.
//! All inline Z-order Liquid Glass rendering now runs directly inside vendored `femtovg` OpenGL.
use anyhow::{ensure, Result};
use glow::HasContext;
use slint::{BorrowedOpenGLTextureBuilder as ImageBuilder, BorrowedOpenGLTextureOrigin as Origin};

struct State<'a> {
    gl: &'a glow::Context,
    read: Option<glow::Framebuffer>,
    active: u32,
    texture0: Option<glow::Texture>,
    unpack: Option<glow::Buffer>,
    pack: Option<glow::Buffer>,
    pixel_store: [(u32, i32); 8],
}

impl<'a> State<'a> {
    unsafe fn save(gl: &'a glow::Context) -> Self {
        let active = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
        gl.active_texture(glow::TEXTURE0);
        let texture0 = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
        Self {
            gl,
            read: gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING),
            active,
            texture0,
            unpack: gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING),
            pack: gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING),
            pixel_store: [
                glow::UNPACK_ALIGNMENT,
                glow::UNPACK_ROW_LENGTH,
                glow::UNPACK_SKIP_PIXELS,
                glow::UNPACK_SKIP_ROWS,
                glow::PACK_ALIGNMENT,
                glow::PACK_ROW_LENGTH,
                glow::PACK_SKIP_PIXELS,
                glow::PACK_SKIP_ROWS,
            ]
            .map(|p| (p, gl.get_parameter_i32(p))),
        }
    }
}

impl Drop for State<'_> {
    fn drop(&mut self) {
        unsafe {
            let gl = self.gl;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.read);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, self.texture0);
            gl.active_texture(self.active);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.unpack);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.pack);
            for (p, value) in self.pixel_store {
                gl.pixel_store_i32(p, value);
            }
        }
    }
}

pub struct BackdropGpu {
    gl: glow::Context,
    source: glow::Texture,
    source_size: (u32, u32),
    pub uploads: u64,
    pub driver: String,
}

impl BackdropGpu {
    pub unsafe fn new(gl: glow::Context) -> Result<Self> {
        let (source, driver) = {
            let _state = State::save(&gl);
            let source = gl.create_texture().map_err(anyhow::Error::msg)?;
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(source));
            for (p, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, value as i32);
            }
            let driver = format!(
                "{} / {} / {}",
                gl.get_parameter_string(glow::VENDOR),
                gl.get_parameter_string(glow::RENDERER),
                gl.get_parameter_string(glow::VERSION)
            );
            (source, driver)
        };
        Ok(Self {
            gl,
            source,
            source_size: (0, 0),
            uploads: 0,
            driver,
        })
    }

    pub unsafe fn upload(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<slint::Image> {
        ensure!(
            rgba.len() == width as usize * height as usize * 4,
            "Invalid backdrop pixel buffer"
        );
        let _state = State::save(&self.gl);
        self.gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        for (p, value) in [
            (glow::UNPACK_ALIGNMENT, 1),
            (glow::UNPACK_ROW_LENGTH, 0),
            (glow::UNPACK_SKIP_PIXELS, 0),
            (glow::UNPACK_SKIP_ROWS, 0),
        ] {
            self.gl.pixel_store_i32(p, value);
        }
        self.gl.active_texture(glow::TEXTURE0);
        self.gl.bind_texture(glow::TEXTURE_2D, Some(self.source));
        if self.source_size == (width, height) {
            self.gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
        } else {
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width as i32,
                height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
            self.source_size = (width, height);
        }
        self.uploads += 1;
        ensure!(
            self.gl.get_error() == glow::NO_ERROR,
            "OpenGL backdrop upload failed"
        );
        Ok(
            ImageBuilder::new_gl_2d_rgba_texture(self.source.0, self.source_size.into())
                .origin(Origin::TopLeft)
                .build(),
        )
    }

    pub unsafe fn capture_backbuffer_png(
        &self,
        path: &std::path::Path,
        phys_w: u32,
        phys_h: u32,
    ) -> Result<()> {
        ensure!(phys_w > 0 && phys_h > 0, "Invalid capture dimensions");
        let _state = State::save(&self.gl);
        self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        for (p, value) in [
            (glow::PACK_ALIGNMENT, 1),
            (glow::PACK_ROW_LENGTH, 0),
            (glow::PACK_SKIP_PIXELS, 0),
            (glow::PACK_SKIP_ROWS, 0),
        ] {
            self.gl.pixel_store_i32(p, value);
        }
        let mut raw = vec![0u8; (phys_w as usize) * (phys_h as usize) * 4];
        self.gl.read_pixels(
            0,
            0,
            phys_w as i32,
            phys_h as i32,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut raw)),
        );
        ensure!(
            self.gl.get_error() == glow::NO_ERROR,
            "OpenGL read_pixels capture failed"
        );
        let stride = (phys_w as usize) * 4;
        let mut flipped = vec![0u8; raw.len()];
        for row in 0..(phys_h as usize) {
            let src_row = (phys_h as usize) - 1 - row;
            flipped[row * stride..(row + 1) * stride]
                .copy_from_slice(&raw[src_row * stride..(src_row + 1) * stride]);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        image::save_buffer(path, &flipped, phys_w, phys_h, image::ColorType::Rgba8)?;
        Ok(())
    }

    pub unsafe fn destroy(self) {
        self.gl.delete_texture(self.source);
    }
}
