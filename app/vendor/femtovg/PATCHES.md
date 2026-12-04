# Retained FemtoVG renderer patch

Source: femtovg 0.20.4 from crates.io, matching the locked Slint 1.15.1 dependency.
Original source and license files (`LICENSE-MIT`, `LICENSE-APACHE`) are retained verbatim.

## Local changes (`#[cfg(windows)]` only)
- Added `src/text/dwrite_rasterizer.rs`: rasterizes non-color UI glyphs on Windows using
  native DirectWrite (`IDWriteFactory5::CreateInMemoryFontFileLoader` +
  `IDWriteFactory2::CreateGlyphRunAnalysis` with `DWRITE_GRID_FIT_MODE_ENABLED` and
  Windows' recommended hinted rendering mode). Color emoji/bitmap glyphs continue to
  fall back cleanly to `swash`.
- Updated `src/text.rs`: on Windows, snaps glyph horizontal placement to whole physical
  pixels (`subpixel_location = 0`, `glyph.x.round()`) to eliminate 0.1px fractional
  grayscale blurring on small UI stems, and invokes DirectWrite before `swash` for
  normal filled text.
- macOS and other non-Windows targets are completely unchanged.
