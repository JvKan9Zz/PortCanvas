// Discover and register a FemtoVG-renderable macOS system CJK font family into
// Slint's shared `fontique` collection.
//
// Two macOS 15+/26 platform traps require explicit handling here:
// 1. `fontique 0.7` only scans `{~,/,/System}/Library/Fonts`, missing MobileAsset
//    fonts under `/System/Library/AssetsV2` and private framework fonts.
// 2. Apple's default `PingFangUI.ttc` under `/System/Library/PrivateFrameworks/...`
//    uses Apple's proprietary `hvgl` table with NO `glyf`/`CFF`/`CFF2` outlines.
//    Its `cmap` and `hmtx` parse normally, so layout reserves space while FemtoVG's
//    `ttf-parser` / `swash` rasterizer draws ZERO pixels (invisible blank text).
//
// Therefore we MUST validate `ttf_parser::Face::outline_glyph()` produces real
// vector curves (both CJK and ASCII) BEFORE registering any font bytes into
// `sharedfontique::COLLECTION`, rejecting `hvgl`-only fonts completely and cleanly
// selecting a real outline-capable system font (outline-verified PingFang SC if
// installed, otherwise built-in Hiragino Sans GB / Heiti SC).

use std::collections::HashSet;
use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use i_slint_common::sharedfontique::{self, fontique};

#[repr(C)]
#[derive(Clone, Copy)]
struct CFRange {
    location: isize,
    length: isize,
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CT_FONT_UI_FONT_SYSTEM: u32 = 2;

const PROBE_CHARS: &[char] = &[
    '设', '备', '热', '点', '插', '件', '网', '页', 'A', 'a', '0', '9', 'P',
];

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> *const c_void;
    fn CFStringGetLength(the_string: *const c_void) -> isize;
    fn CFURLGetFileSystemRepresentation(
        url: *const c_void,
        resolve_against_base: u8,
        buffer: *mut u8,
        max_buf_len: isize,
    ) -> u8;
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontURLAttribute: *const c_void;
    fn CTFontCreateWithName(
        name: *const c_void,
        size: f64,
        matrix: *const c_void,
    ) -> *const c_void;
    fn CTFontCreateUIFontForLanguage(
        ui_type: u32,
        size: f64,
        language: *const c_void,
    ) -> *const c_void;
    fn CTFontCreateForStringWithLanguage(
        current_font: *const c_void,
        string: *const c_void,
        range: CFRange,
        language: *const c_void,
    ) -> *const c_void;
    fn CTFontCopyAttribute(font: *const c_void, attribute: *const c_void) -> *const c_void;
}

struct CfGuard(*const c_void);

impl CfGuard {
    fn new(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct OutlineCounter {
    commands: usize,
}

impl ttf_parser::OutlineBuilder for OutlineCounter {
    fn move_to(&mut self, _: f32, _: f32) {
        self.commands += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {
        self.commands += 1;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.commands += 1;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.commands += 1;
    }
    fn close(&mut self) {
        self.commands += 1;
    }
}

fn glyph_has_outline(face: &ttf_parser::Face<'_>, ch: char) -> bool {
    let Some(gid) = face.glyph_index(ch) else {
        return false;
    };
    if gid.0 == 0 {
        return false;
    }
    let mut counter = OutlineCounter { commands: 0 };
    let Some(bbox) = face.outline_glyph(gid, &mut counter) else {
        return false;
    };
    counter.commands > 0 && bbox.width() > 0 && bbox.height() > 0
}

fn face_is_renderable(data: &[u8], index: u32, chars: &[char]) -> bool {
    let Ok(face) = ttf_parser::Face::parse(data, index) else {
        return false;
    };
    chars.iter().all(|&ch| glyph_has_outline(&face, ch))
}

fn file_has_renderable_cjk_face(data: &[u8]) -> bool {
    let count = ttf_parser::fonts_in_collection(data).unwrap_or(1);
    (0..count).any(|idx| face_is_renderable(data, idx, PROBE_CHARS))
}

fn cf_string(text: &str) -> Option<CfGuard> {
    let ptr = unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            text.as_ptr(),
            text.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
            0,
        )
    };
    CfGuard::new(ptr)
}

fn font_file_path(font: *const c_void) -> Option<PathBuf> {
    if font.is_null() {
        return None;
    }
    let url = CfGuard::new(unsafe { CTFontCopyAttribute(font, kCTFontURLAttribute) })?;
    let mut buf = vec![0u8; 4096];
    let ok = unsafe {
        CFURLGetFileSystemRepresentation(url.as_ptr(), 1, buf.as_mut_ptr(), buf.len() as isize)
    };
    if ok == 0 {
        return None;
    }
    let cstr = CStr::from_bytes_until_nul(&buf).ok()?;
    let path_str = cstr.to_str().ok()?;
    if path_str.is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

fn collect_assets_v2_pingfang(out: &mut Vec<PathBuf>) {
    let base = Path::new("/System/Library/AssetsV2/com_apple_MobileAsset_Font7");
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let asset_dir = entry.path().join("AssetData");
        let Ok(files) = std::fs::read_dir(&asset_dir) else {
            continue;
        };
        for file in files.flatten() {
            let p = file.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                let lower = name.to_ascii_lowercase();
                if lower.starts_with("pingfang") && (lower.ends_with(".ttc") || lower.ends_with(".ttf") || lower.ends_with(".otf")) {
                    out.push(p);
                }
            }
        }
    }
}

fn discover_cjk_font_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if p.is_file() && seen.insert(p.clone()) {
            paths.push(p);
        }
    };

    // 1. Ask CoreText for PingFang / Hiragino / zh-Hans fallback (hvgl-only files will
    //    be rejected by `file_has_renderable_cjk_face` before registration).
    for name in ["PingFang SC", "PingFangSC-Regular", "Hiragino Sans GB", "Heiti SC"] {
        if let Some(cf_name) = cf_string(name) {
            if let Some(font) =
                CfGuard::new(unsafe { CTFontCreateWithName(cf_name.as_ptr(), 14.0, std::ptr::null()) })
            {
                if let Some(path) = font_file_path(font.as_ptr()) {
                    push(path);
                }
            }
        }
    }

    if let (Some(lang), Some(sample)) = (cf_string("zh-Hans"), cf_string("设备连接与管理热点局域网"))
    {
        if let Some(base) = CfGuard::new(unsafe {
            CTFontCreateUIFontForLanguage(K_CT_FONT_UI_FONT_SYSTEM, 14.0, lang.as_ptr())
        }) {
            let len = unsafe { CFStringGetLength(sample.as_ptr()) };
            if let Some(resolved) = CfGuard::new(unsafe {
                CTFontCreateForStringWithLanguage(
                    base.as_ptr(),
                    sample.as_ptr(),
                    CFRange { location: 0, length: len },
                    lang.as_ptr(),
                )
            }) {
                if let Some(path) = font_file_path(resolved.as_ptr()) {
                    push(path);
                }
            }
        }
    }

    // 2. Check downloadable MobileAsset PingFang (may have standard CFF/glyf outlines).
    let mut asset_paths = Vec::new();
    collect_assets_v2_pingfang(&mut asset_paths);
    for p in asset_paths {
        push(p);
    }

    // 3. Built-in macOS system CJK fonts with standard CFF / TrueType `glyf` outlines.
    for fallback in [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ] {
        push(PathBuf::from(fallback));
    }

    paths
}

fn family_is_renderable_for_ui(
    collection: &mut sharedfontique::Collection,
    family_id: fontique::FamilyId,
) -> bool {
    let text_context = femtovg::TextContext::default();
    for weight in [400.0_f32, 600.0_f32] {
        let mut query = collection.query();
        query.set_families(std::iter::once(fontique::QueryFamily::from(family_id)));
        query.set_attributes(fontique::Attributes {
            weight: fontique::FontWeight::new(weight),
            style: fontique::FontStyle::Normal,
            width: fontique::FontWidth::NORMAL,
        });
        let mut matched: Option<fontique::QueryFont> = None;
        query.matches_with(|qf| {
            matched = Some(qf.clone());
            fontique::QueryStatus::Stop
        });
        let Some(qf) = matched else {
            return false;
        };
        if !face_is_renderable(qf.blob.data(), qf.index, PROBE_CHARS) {
            return false;
        }
        if text_context
            .add_shared_font_with_index(qf.blob.clone(), qf.index)
            .is_err()
        {
            return false;
        }
    }
    true
}

fn family_priority(name: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    if lower == "pingfang sc" {
        0
    } else if lower == ".pingfang sc" {
        1
    } else if lower == "hiragino sans gb" {
        2
    } else if lower == "heiti sc" {
        3
    } else if lower.contains("pingfang") && lower.contains("sc") {
        4
    } else if lower.contains("heiti") && lower.contains("sc") {
        5
    } else if lower.contains("songti") && lower.contains("sc") {
        8
    } else {
        10
    }
}

fn pick_best_existing_family(
    collection: &mut sharedfontique::Collection,
) -> Option<(fontique::FamilyId, String, u8)> {
    let mut best: Option<(fontique::FamilyId, String, u8)> = None;
    for name in [
        "PingFang SC",
        ".PingFang SC",
        "Hiragino Sans GB",
        "Heiti SC",
        "Songti SC",
        "Arial Unicode MS",
    ] {
        let Some(family_id) = collection.family_id(name) else {
            continue;
        };
        if !family_is_renderable_for_ui(collection, family_id) {
            continue;
        }
        let canonical = collection.family_name(family_id).unwrap_or(name).to_owned();
        let prio = family_priority(&canonical);
        if best.as_ref().is_none_or(|(_, _, bp)| prio < *bp) {
            best = Some((family_id, canonical, prio));
        }
    }
    best
}

fn register_validated_path(
    collection: &mut sharedfontique::Collection,
    path: &Path,
) -> Option<(fontique::FamilyId, String, u8)> {
    let bytes = std::fs::read(path).ok()?;
    // CRITICAL: Reject `hvgl`-only fonts (e.g. macOS 15+/26 PingFangUI.ttc) BEFORE
    // calling `collection.register_fonts` so they never pollute fontique with a
    // family whose glyphs shape cleanly yet render 0 pixels in FemtoVG.
    if !file_has_renderable_cjk_face(&bytes) {
        return None;
    }
    let registered = collection.register_fonts(bytes.into(), None);
    let mut best: Option<(fontique::FamilyId, String, u8)> = None;
    for (family_id, _infos) in registered {
        let Some(name) = collection.family_name(family_id).map(str::to_owned) else {
            continue;
        };
        if !family_is_renderable_for_ui(collection, family_id) {
            continue;
        }
        let prio = family_priority(&name);
        if best.as_ref().is_none_or(|(_, _, bp)| prio < *bp) {
            best = Some((family_id, name, prio));
        }
    }
    best
}

static REGISTERED_FAMILY: OnceLock<Option<String>> = OnceLock::new();

/// Discover and register a FemtoVG-renderable native macOS CJK font family into
/// Slint's shared `fontique` collection and attach it to CJK script fallbacks.
/// Strictly rejects `hvgl`-only fonts (such as macOS 15+/26 `PingFangUI.ttc`)
/// whose glyphs have no standard `glyf`/`CFF`/`CFF2` vector outlines.
pub fn register_macos_system_cjk_fonts() -> Option<String> {
    REGISTERED_FAMILY
        .get_or_init(|| {
            let paths = discover_cjk_font_paths();
            let mut collection = sharedfontique::get_collection();
            let mut best = pick_best_existing_family(&mut collection);

            if best.as_ref().is_none_or(|(_, _, prio)| *prio > 1) {
                for path in paths {
                    if let Some(cand) = register_validated_path(&mut collection, &path) {
                        let is_ideal = cand.2 <= 1;
                        if best.as_ref().is_none_or(|(_, _, bp)| cand.2 < *bp) {
                            best = Some(cand);
                        }
                        if is_ideal {
                            break;
                        }
                    }
                }
                // Re-check known families in case newly registered files added a weight
                // (e.g. STHeiti Light + STHeiti Medium combining into Heiti SC).
                if let Some(existing) = pick_best_existing_family(&mut collection) {
                    if best.as_ref().is_none_or(|(_, _, bp)| existing.2 < *bp) {
                        best = Some(existing);
                    }
                }
            }

            let (family_id, family_name, _) = best?;

            // Attach as fallback for Han/CJK scripts and locales so both UI text and
            // monospace terminal cells render visible Chinese glyphs without tofu.
            for script in ["Hani", "Bopo", "Hira", "Kana"] {
                collection.append_fallbacks(
                    fontique::FallbackKey::new(fontique::Script::from(script), None),
                    std::iter::once(family_id),
                );
            }
            for locale in ["zh-Hans", "zh-CN", "zh-Hant", "ja"] {
                collection.append_fallbacks(
                    fontique::FallbackKey::from(("Hani", locale)),
                    std::iter::once(family_id),
                );
            }
            for generic in [
                fontique::GenericFamily::SansSerif,
                fontique::GenericFamily::SystemUi,
                fontique::GenericFamily::UiSansSerif,
            ] {
                collection.append_generic_families(generic, std::iter::once(family_id));
            }
            Some(family_name)
        })
        .clone()
}

/// Verify that a registered macOS font family resolves for Regular (400) and Semibold (600),
/// loads cleanly into FemtoVG, maps every non-whitespace character in `sample` to a non-zero
/// glyph ID, AND extracts non-empty vector outlines via `ttf_parser::Face::outline_glyph`
/// (ensuring `hvgl`-only invisible fonts can never pass).
pub fn verify_macos_cjk_glyphs(family: &str, sample: &str) -> Result<(), String> {
    let mut collection = sharedfontique::get_collection();
    let family_id = collection
        .family_id(family)
        .ok_or_else(|| format!("family '{family}' not found in shared fontique collection"))?;

    let text_context = femtovg::TextContext::default();
    for weight in [400.0_f32, 600.0_f32] {
        let mut query = collection.query();
        query.set_families(std::iter::once(fontique::QueryFamily::from(family_id)));
        query.set_attributes(fontique::Attributes {
            weight: fontique::FontWeight::new(weight),
            style: fontique::FontStyle::Normal,
            width: fontique::FontWidth::NORMAL,
        });
        let mut matched: Option<fontique::QueryFont> = None;
        query.matches_with(|qf| {
            matched = Some(qf.clone());
            fontique::QueryStatus::Stop
        });
        let qf = matched.ok_or_else(|| format!("no match for '{family}' weight {weight}"))?;
        let face = ttf_parser::Face::parse(qf.blob.data(), qf.index)
            .map_err(|e| format!("ttf_parser failed for '{family}' index {}: {e}", qf.index))?;
        for ch in sample.chars().filter(|c| !c.is_whitespace()) {
            let gid = face.glyph_index(ch).map(|g| g.0).unwrap_or(0);
            if gid == 0 {
                return Err(format!(
                    "missing glyph (tofu) for '{ch}' (U+{:04X}) in '{family}' weight {weight}",
                    ch as u32
                ));
            }
            let mut counter = OutlineCounter { commands: 0 };
            let Some(bbox) = face.outline_glyph(ttf_parser::GlyphId(gid), &mut counter) else {
                return Err(format!(
                    "invisible glyph (no glyf/CFF/CFF2 outline, e.g. Apple hvgl-only) for '{ch}' (U+{:04X}) in '{family}' weight {weight}",
                    ch as u32
                ));
            };
            if counter.commands == 0 || bbox.width() <= 0 || bbox.height() <= 0 {
                return Err(format!(
                    "empty outline for '{ch}' (U+{:04X}) in '{family}' weight {weight} (commands={}, bbox={bbox:?})",
                    ch as u32, counter.commands
                ));
            }
        }
        text_context
            .add_shared_font_with_index(qf.blob.clone(), qf.index)
            .map_err(|e| format!("femtovg failed to load '{family}' index {}: {e}", qf.index))?;
    }

    let has_han_fallback = collection
        .fallback_families(fontique::FallbackKey::new(fontique::Script::from("Hani"), None))
        .next()
        .is_some();
    if !has_han_fallback {
        return Err("fontique Hani fallback list is empty".into());
    }
    Ok(())
}
