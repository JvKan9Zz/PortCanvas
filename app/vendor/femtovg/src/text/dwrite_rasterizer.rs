//! Native Windows DirectWrite glyph rasterizer for crisp, TrueType-hinted UI text.
//!
//! Uses `IDWriteFactory5::CreateInMemoryFontFileLoader` + `IDWriteFactory2::CreateGlyphRunAnalysis`
//! with `DWRITE_GRID_FIT_MODE_ENABLED` and `DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC` so Windows
//! executes Microsoft's native TrueType bytecode hinting on system fonts (`Segoe UI`,
//! `Microsoft YaHei UI`, `Consolas`, etc.) without external runtime dependencies.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::core::{IUnknown, Interface, BOOL};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFactory5, IDWriteFontFace,
    IDWriteFontFile, IDWriteInMemoryFontFileLoader,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FACE_TYPE, DWRITE_FONT_FILE_TYPE,
    DWRITE_FONT_SIMULATIONS_NONE, DWRITE_GLYPH_OFFSET, DWRITE_GLYPH_RUN,
    DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_RENDERING_MODE_NATURAL, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
    DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
    DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, DWRITE_TEXTURE_ALIASED_1x1,
    DWRITE_TEXTURE_CLEARTYPE_3x1,
};

use super::FontId;

pub(crate) struct RasterizedGlyph {
    pub width: u32,
    pub height: u32,
    pub bearing_x: i32,
    pub bearing_y: i32,
    pub alpha: Vec<u8>,
}

struct CachedFace {
    _file: IDWriteFontFile,
    face: IDWriteFontFace,
}

pub(crate) struct DirectWriteRasterizer {
    factory: IDWriteFactory,
    factory2: IDWriteFactory2,
    factory5: IDWriteFactory5,
    loader: IDWriteInMemoryFontFileLoader,
    enhanced_contrast: f32,
    faces: RefCell<HashMap<FontId, Option<CachedFace>>>,
}

impl Drop for DirectWriteRasterizer {
    fn drop(&mut self) {
        self.faces.borrow_mut().clear();
        unsafe {
            let _ = self.factory.UnregisterFontFileLoader(&self.loader);
        }
    }
}

impl DirectWriteRasterizer {
    pub(crate) fn new() -> Option<Self> {
        unsafe {
            let factory5: IDWriteFactory5 =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let factory: IDWriteFactory = factory5.cast().ok()?;
            let factory2: IDWriteFactory2 = factory5.cast().ok()?;
            let loader = factory5.CreateInMemoryFontFileLoader().ok()?;
            // Registering the loader enables CreateFontFace for in-memory font files.
            factory.RegisterFontFileLoader(&loader).ok()?;
            let params = factory.CreateRenderingParams().ok()?;
            let enhanced_contrast = params.GetEnhancedContrast().clamp(0.0, 1.0);
            Some(Self {
                factory,
                factory2,
                factory5,
                loader,
                enhanced_contrast,
                faces: RefCell::new(HashMap::new()),
            })
        }
    }

    fn face_for(&self, font_id: FontId, data: &[u8], face_index: u32) -> Option<IDWriteFontFace> {
        let mut faces = self.faces.borrow_mut();
        if let Some(entry) = faces.get(&font_id) {
            return entry.as_ref().map(|cached| cached.face.clone());
        }
        let created = self.create_face(data, face_index);
        let result = created.as_ref().map(|cached| cached.face.clone());
        faces.insert(font_id, created);
        result
    }

    fn create_face(&self, data: &[u8], face_index: u32) -> Option<CachedFace> {
        if data.is_empty() || data.len() > u32::MAX as usize {
            return None;
        }
        unsafe {
            // Passing None as ownerObject asks DirectWrite to own a safe copy of the font bytes.
            let font_file = self
                .loader
                .CreateInMemoryFontFileReference(
                    &self.factory5,
                    data.as_ptr() as *const c_void,
                    data.len() as u32,
                    None::<&IUnknown>,
                )
                .ok()?;

            let mut is_supported = BOOL(0);
            let mut file_type = DWRITE_FONT_FILE_TYPE(0);
            let mut face_type = DWRITE_FONT_FACE_TYPE(0);
            let mut num_faces = 0u32;
            font_file
                .Analyze(
                    &mut is_supported,
                    &mut file_type,
                    Some(&mut face_type),
                    &mut num_faces,
                )
                .ok()?;
            if !is_supported.as_bool() || face_index >= num_faces {
                return None;
            }

            let face = self
                .factory
                .CreateFontFace(
                    face_type,
                    &[Some(font_file.clone())],
                    face_index,
                    DWRITE_FONT_SIMULATIONS_NONE,
                )
                .ok()?;
            Some(CachedFace {
                _file: font_file,
                face,
            })
        }
    }

    pub(crate) fn rasterize(
        &self,
        font_id: FontId,
        data: &[u8],
        face_index: u32,
        font_size: f32,
        glyph_id: u16,
    ) -> Option<RasterizedGlyph> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        let face = self.face_for(font_id, data, face_index)?;

        unsafe {
            // Respect Microsoft's `gasp` table design for Windows UI fonts (`Microsoft YaHei UI`,
            // `Segoe UI`, `Consolas`): use `DWRITE_RENDERING_MODE_NATURAL` (pixel-grid vertical
            // hinting WITHOUT vertical symmetric smoothing) at UI sizes <= 24px so both regular
            // and bold stems snap crisply to whole pixel rows without soft top/bottom halos, and
            // `NATURAL_SYMMETRIC` for larger display headings.
            let rendering_mode = if font_size <= 24.0 {
                DWRITE_RENDERING_MODE_NATURAL
            } else {
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC
            };

            let advance = 0.0f32;
            let offset = DWRITE_GLYPH_OFFSET::default();
            let mut run = DWRITE_GLYPH_RUN {
                fontFace: ManuallyDrop::new(Some(face)),
                fontEmSize: font_size,
                glyphCount: 1,
                glyphIndices: &glyph_id,
                glyphAdvances: &advance,
                glyphOffsets: &offset,
                isSideways: BOOL(0),
                bidiLevel: 0,
            };

            // Primary path: DirectWrite grid-fitted grayscale alpha texture (1 byte/pixel).
            let analysis = self.factory2.CreateGlyphRunAnalysis(
                &run,
                None,
                rendering_mode,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_ENABLED,
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                0.0,
                0.0,
            );

            let result = match analysis {
                Ok(analysis) => {
                    let bounds = analysis
                        .GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1)
                        .ok();
                    if let Some(rect) = bounds.filter(|r| r.right > r.left && r.bottom > r.top) {
                        let w = (rect.right - rect.left) as u32;
                        let h = (rect.bottom - rect.top) as u32;
                        let mut alpha = vec![0u8; (w * h) as usize];
                        if analysis
                            .CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &rect, &mut alpha)
                            .is_ok()
                        {
                            self.apply_contrast(&mut alpha);
                            Some(RasterizedGlyph {
                                width: w,
                                height: h,
                                bearing_x: rect.left,
                                bearing_y: -rect.top,
                                alpha,
                            })
                        } else {
                            None
                        }
                    } else {
                        // Try ClearType 3x1 coverage collapsed to balanced grayscale if 1x1 was empty.
                        self.rasterize_cleartype_fallback(&run, rendering_mode)
                    }
                }
                Err(_) => self.rasterize_cleartype_fallback(&run, rendering_mode),
            };

            ManuallyDrop::drop(&mut run.fontFace);
            result
        }
    }

    unsafe fn rasterize_cleartype_fallback(
        &self,
        run: &DWRITE_GLYPH_RUN,
        rendering_mode: windows::Win32::Graphics::DirectWrite::DWRITE_RENDERING_MODE,
    ) -> Option<RasterizedGlyph> {
        let analysis = self
            .factory2
            .CreateGlyphRunAnalysis(
                run,
                None,
                rendering_mode,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_ENABLED,
                DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
                0.0,
                0.0,
            )
            .ok()?;
        let rect = analysis
            .GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)
            .ok()?;
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return None;
        }
        let w = (rect.right - rect.left) as u32;
        let h = (rect.bottom - rect.top) as u32;
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        analysis
            .CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &rect, &mut rgb)
            .ok()?;
        let mut alpha = Vec::with_capacity((w * h) as usize);
        for px in rgb.chunks_exact(3) {
            let avg = ((px[0] as u32 + px[1] as u32 + px[2] as u32 + 1) / 3) as u8;
            alpha.push(avg);
        }
        self.apply_contrast(&mut alpha);
        Some(RasterizedGlyph {
            width: w,
            height: h,
            bearing_x: rect.left,
            bearing_y: -rect.top,
            alpha,
        })
    }

    #[inline]
    fn apply_contrast(&self, alpha: &mut [u8]) {
        // Apply gentle Windows DirectWrite enhanced-contrast curve so hinted 1px strokes remain
        // crisp in sRGB OpenGL blending without darkening faint anti-aliased fringes on bold stems.
        let k = (self.enhanced_contrast * 0.25).clamp(0.0, 0.18);
        for a in alpha.iter_mut() {
            let v = *a;
            if v > 0 && v < 255 {
                let x = v as f32 / 255.0;
                let boosted = (x + k * x * (1.0 - x)).clamp(0.0, 1.0);
                *a = (boosted * 255.0).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slotmap::SlotMap;

    #[test]
    fn dwrite_rasterizes_segoe_ui_and_yahei_ttc() {
        let rasterizer = DirectWriteRasterizer::new().expect("DirectWrite factory must initialize");
        let mut ids: SlotMap<slotmap::DefaultKey, ()> = SlotMap::new();

        for (path, face_index, ch) in [
            (r"C:\Windows\Fonts\segoeui.ttf", 0u32, 'A'),
            (r"C:\Windows\Fonts\msyh.ttc", 0u32, '设'),
            (r"C:\Windows\Fonts\msyh.ttc", 1u32, '设'),
        ] {
            let Ok(data) = std::fs::read(path) else {
                continue;
            };
            let face = ttf_parser::Face::parse(&data, face_index).expect("parse system font");
            let glyph_id = face.glyph_index(ch).expect("glyph index").0;
            let font_id = FontId(ids.insert(()));
            let glyph = rasterizer
                .rasterize(font_id, &data, face_index, 17.5, glyph_id)
                .unwrap_or_else(|| panic!("DirectWrite failed for {path}#{face_index} '{ch}'"));
            assert!(glyph.width > 0 && glyph.height > 0);
            let max_alpha = glyph.alpha.iter().copied().max().unwrap_or(0);
            let mid_count = glyph.alpha.iter().filter(|&&a| a > 0 && a < 255).count();
            eprintln!(
                "dwrite {path}#{face_index} '{ch}' => {}x{} bearing=({},{}) max={} mid={} total={}",
                glyph.width,
                glyph.height,
                glyph.bearing_x,
                glyph.bearing_y,
                max_alpha,
                mid_count,
                glyph.alpha.len()
            );
            assert!(max_alpha >= 200, "expected solid stroke coverage");
            assert!(mid_count > 0, "expected grayscale anti-aliasing");
        }
    }
}
