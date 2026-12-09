# Retained FemtoVG renderer patch

Source: femtovg 0.20.4 from crates.io, matching the locked Slint 1.15.1 dependency.
Original source and license files (`LICENSE-MIT`, `LICENSE-APACHE`) are retained verbatim.

## Local changes (`#[cfg(windows)]` only)
- Added `src/text/dwrite_rasterizer.rs`: rasterizes non-color UI glyphs on Windows using
  native DirectWrite (`IDWriteFactory5::CreateInMemoryFontFileLoader` +
  `IDWriteFactory2::CreateGlyphRunAnalysis` with `DWRITE_GRID_FIT_MODE_ENABLED`,
  `DWRITE_RENDERING_MODE_NATURAL` for UI sizes <= 24px matching Microsoft's `gasp` table
  to avoid vertical smoothing blur on regular and bold stems, and
  `DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC` for larger display headings). Color
  emoji/bitmap glyphs continue to fall back cleanly to `swash`.
- Updated `src/text.rs`: on Windows, snaps glyph horizontal placement to whole physical
  pixels (`subpixel_location = 0`, `glyph.x.round()`) to eliminate 0.1px fractional
  grayscale blurring on small UI stems, invokes DirectWrite before `swash` for normal
  filled text, and reuses an atlas-upload `RGBA8` scratch buffer across glyphs.
- Precomputes a 256-entry contrast LUT in `DirectWriteRasterizer` to eliminate per-pixel
  floating-point math during rasterization.
- Caps the Liquid Glass Dual-Kawase blur pyramid first downsample (`blur_d1_dims`) long edge
  at 640px preserving aspect ratio to cut fullscreen 1440p/4K GPU blur fill-rate and VRAM.
- macOS and other non-Windows targets remain unchanged in rendering output.
