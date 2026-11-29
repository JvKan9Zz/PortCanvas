# Retained Slint FemtoVG renderer patch

Source: i-slint-renderer-femtovg 1.15.1 from crates.io, matching the locked Slint release.
Original source and license texts are retained. Local renderer changes are in
`itemrenderer.rs`, `images.rs` and `lib.rs`.

Backported [Slint PR #11335](https://github.com/slint-ui/slint/pull/11335),
commit 120159a0dad0addabb2018cca68cbff7557fb53e, to the 1.15.1 glyph API.
Align translation-only canvas origins to physical pixels for text and its
decorations, then restore the original transform, and round per-glyph baseline
`y` positions (`glyph.y + y_offset`) to physical pixel rows so vertically
centered small UI text does not blur across half-pixel rows. Rotations and
scaling retain their existing behavior.
No framework or renderer version is upgraded.

The Windows settings sheet asks the renderer to blur the workbench layer for
the current frame. FemtoVG filters the live workbench texture before drawing
the settings controls. An externally updated material texture invalidates the
layer through its revision. The layer releases its cached textures when the
settings transition ends.

The explicit font_probe example exercises fractional physical-pixel origins
using the actual native GPU renderer.

On macOS 15+/26, Apple moved system UI PingFang into `PingFangUI.ttc` using a
proprietary `hvgl` outline table (no `glyf`/`CFF`/`CFF2`), which neither `ttf-parser`
nor `swash` can outline. `macos_fonts.rs` verifies `outline_glyph()` produces non-empty
vector paths before registering any font into Slint's shared `fontique` collection,
rejecting `hvgl`-only files and selecting an outline-capable system CJK family (such as
outline-verified `PingFang SC` or built-in `Hiragino Sans GB` / `Heiti SC`) plus CJK
fallback maps before UI creation.
Source licenses remain under LICENSES/.
