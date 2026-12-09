# Retained Slint FemtoVG renderer patch

Source: i-slint-renderer-femtovg 1.15.1 from crates.io, matching the locked Slint release.
Original source and license texts are retained. Local renderer changes are in
`itemrenderer.rs`, `images.rs`, `lib.rs`, `macos_fonts.rs` and `windows_fonts.rs`.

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

On macOS 15+/26/27, Apple stores `PingFang.ttc` under `/System/Library/AssetsV2`,
which `fontique` 0.7's `Library/Fonts` directory scan misses, while newer macOS
releases also resolve `PingFang SC` to the reserved `hvgl`-only `PingFangUI.ttc`
(which lacks `glyf`/`CFF`/`CFF2` outlines readable by `ttf-parser`/FemtoVG).
`macos_fonts.rs` resolves the active system CJK font path via CoreText (preferring
`PingFangSC-Regular`), validates that faces expose renderable vector outlines
before registering them into Slint's shared `fontique` collection and CJK fallback
maps, and enforces outline renderability in `verify_macos_cjk_glyphs`.
In `itemrenderer.rs`, `visit_opacity` skips and releases layer cache entries while
`opacity <= 0.0`, and `render_layer` releases `None` cache entries rather than
retaining an empty entry with zero tracked child dependencies so panels fading in
from `visible: false` / `opacity: 0` (such as the sliding terminal drawer and modals)
render immediately on their first visible frame instead of staying blank until
`opacity == 1.0`.
On Windows, `itemrenderer.rs` rounds per-glyph horizontal positions (`glyph.x`)
to whole physical pixels so DirectWrite grid-fitted glyph bitmaps map 1:1 to screen
pixels without fractional horizontal blur, snaps offscreen FBO layer origins and
translate-only layer blits (`visit_clip` rounded-rect clip layers and
`render_and_blend_layer`) to whole physical pixels so `GL_LINEAR` compositing never
resamples text and borders inside clipped rounded cards at fractional DPI coordinates,
and `windows_fonts.rs` queries the active
Windows system UI font (`NONCLIENTMETRICSW.lfMessageFont`) while registering the
system CJK UI font into `fontique`'s `Latn`/`Zyyy`/`Hani` fallback maps so fullwidth
CJK punctuation following ASCII text (`API Key（...）`) never renders as tofu.
Rounded-rect `visit_clip` offscreen layers also inherit the parent render target as
their Liquid Glass backdrop source (while still tracking cached-parent ownership for
nested opacity layer GC) so nested inline glass surfaces never sample an empty
transparent-black clip FBO.
`images.rs` and `itemrenderer.rs` reuse exclusively-owned streaming `EmbeddedImage`
GPU textures in-place via `glTexSubImage2D` (`try_update_embedded_in_place`) when
dimensions, pixel format, and sampling flags match, eliminating per-frame VRAM
texture allocation/deletion churn for video wallpapers and remote desktop streams.
Source licenses remain under LICENSES/.
