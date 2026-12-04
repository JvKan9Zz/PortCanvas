// Query the active Windows system UI font (NONCLIENTMETRICSW.lfMessageFont) and ensure
// Windows system CJK UI fonts are registered into Slint's shared fontique fallback lists
// for Common/Latin scripts so mixed Latin + fullwidth CJK punctuation (such as `API Key（...）`)
// never renders as missing-glyph tofu boxes on any Windows locale.

use std::ffi::c_void;
use std::sync::OnceLock;

use i_slint_common::sharedfontique::{self, fontique, ttf_parser};

const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;

#[repr(C)]
#[derive(Clone, Copy)]
struct LogFontW {
    lf_height: i32,
    lf_width: i32,
    lf_escapement: i32,
    lf_orientation: i32,
    lf_weight: i32,
    lf_italic: u8,
    lf_underline: u8,
    lf_strike_out: u8,
    lf_char_set: u8,
    lf_out_precision: u8,
    lf_clip_precision: u8,
    lf_quality: u8,
    lf_pitch_and_family: u8,
    lf_face_name: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NonClientMetricsW {
    cb_size: u32,
    i_border_width: i32,
    i_scroll_width: i32,
    i_scroll_height: i32,
    i_caption_width: i32,
    i_caption_height: i32,
    lf_caption_font: LogFontW,
    i_sm_caption_width: i32,
    i_sm_caption_height: i32,
    lf_sm_caption_font: LogFontW,
    i_menu_width: i32,
    i_menu_height: i32,
    lf_menu_font: LogFontW,
    lf_status_font: LogFontW,
    lf_message_font: LogFontW,
    i_padded_border_width: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut c_void,
        f_win_ini: u32,
    ) -> i32;
}

fn query_system_message_font() -> Option<String> {
    let mut metrics: NonClientMetricsW = unsafe { std::mem::zeroed() };
    metrics.cb_size = std::mem::size_of::<NonClientMetricsW>() as u32;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cb_size,
            (&mut metrics as *mut NonClientMetricsW).cast::<c_void>(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = metrics
        .lf_message_font
        .lf_face_name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(metrics.lf_message_font.lf_face_name.len());
    let name = String::from_utf16_lossy(&metrics.lf_message_font.lf_face_name[..end])
        .trim()
        .to_owned();
    if name.is_empty() { None } else { Some(name) }
}

fn family_covers_sample(
    collection: &mut sharedfontique::Collection,
    family_id: fontique::FamilyId,
    sample: &str,
) -> bool {
    let mut query = collection.query();
    query.set_families(std::iter::once(fontique::QueryFamily::from(family_id)));
    query.set_attributes(fontique::Attributes {
        weight: fontique::FontWeight::NORMAL,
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
    let Ok(face) = ttf_parser::Face::parse(qf.blob.data(), qf.index) else {
        return false;
    };
    sample
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|ch| face.glyph_index(ch).is_some_and(|gid| gid.0 != 0))
}

static REGISTERED_WINDOWS_FONT: OnceLock<Option<String>> = OnceLock::new();

/// Query the OS default Windows UI font (`NONCLIENTMETRICSW.lfMessageFont`) and append
/// Windows' system CJK UI font to Slint's shared `fontique` fallback lists (including
/// `Latn`/`Zyyy`/`Zinh` so fullwidth CJK punctuation after ASCII never turns into tofu).
pub fn register_windows_system_ui_font() -> Option<String> {
    REGISTERED_WINDOWS_FONT
        .get_or_init(|| {
            let os_font = query_system_message_font();
            let mut collection = sharedfontique::get_collection();

            // Resolve the actual OS default UI font if installed in fontique.
            let primary_name = os_font
                .as_deref()
                .filter(|name| collection.family_id(name).is_some())
                .map(str::to_owned);

            // Pick the best available Windows system CJK UI font for fallback coverage
            // (covering both CJK ideographs and fullwidth punctuation like `（`, `：`, `，`).
            const CJK_SAMPLE: &str = "设备（测试）：，。";
            let mut candidates: Vec<&str> = Vec::with_capacity(5);
            if let Some(ref name) = primary_name {
                candidates.push(name.as_str());
            }
            candidates.extend_from_slice(&[
                "Microsoft YaHei UI",
                "Microsoft YaHei",
                "Yu Gothic UI",
                "Malgun Gothic",
            ]);

            let cjk_fallback = candidates.into_iter().find_map(|name| {
                let id = collection.family_id(name)?;
                family_covers_sample(&mut collection, id, CJK_SAMPLE).then_some(id)
            });

            if let Some(cjk_id) = cjk_fallback {
                // Append to Latin/Common/Inherited scripts as well as CJK scripts so
                // Script=Common fullwidth punctuation (`（`, `：`, `，`) right after ASCII
                // (`API Key（...）`) cleanly falls back instead of rendering tofu boxes.
                for script in ["Latn", "Zyyy", "Zinh", "Hani", "Bopo", "Hira", "Kana"] {
                    collection.append_fallbacks(
                        fontique::FallbackKey::new(fontique::Script::from(script), None),
                        std::iter::once(cjk_id),
                    );
                }
                for locale in ["zh-Hans", "zh-CN", "zh-Hant", "ja", "en-US"] {
                    collection.append_fallbacks(
                        fontique::FallbackKey::from(("Hani", locale)),
                        std::iter::once(cjk_id),
                    );
                }
                for generic in [
                    fontique::GenericFamily::SansSerif,
                    fontique::GenericFamily::SystemUi,
                    fontique::GenericFamily::UiSansSerif,
                ] {
                    collection.append_generic_families(generic, std::iter::once(cjk_id));
                }
            }

            primary_name
        })
        .clone()
}

/// Verify that `family` (together with `fontique`'s registered Latin/Common/Han fallbacks)
/// resolves every non-whitespace character in `sample` to a non-zero glyph ID.
pub fn verify_windows_ui_glyphs(family: &str, sample: &str) -> Result<(), String> {
    let mut collection = sharedfontique::get_collection();
    let primary_id = collection
        .family_id(family)
        .ok_or_else(|| format!("family '{family}' not found in shared fontique collection"))?;

    let mut fallback_ids = vec![primary_id];
    for script in ["Latn", "Zyyy", "Hani"] {
        for id in collection
            .fallback_families(fontique::FallbackKey::new(fontique::Script::from(script), None))
        {
            if !fallback_ids.contains(&id) {
                fallback_ids.push(id);
            }
        }
    }

    let mut faces: Vec<fontique::QueryFont> = Vec::new();
    for id in fallback_ids {
        let mut query = collection.query();
        query.set_families(std::iter::once(fontique::QueryFamily::from(id)));
        query.set_attributes(fontique::Attributes {
            weight: fontique::FontWeight::NORMAL,
            style: fontique::FontStyle::Normal,
            width: fontique::FontWidth::NORMAL,
        });
        query.matches_with(|qf| {
            faces.push(qf.clone());
            fontique::QueryStatus::Stop
        });
    }

    for ch in sample.chars().filter(|c| !c.is_whitespace()) {
        let found = faces.iter().any(|qf| {
            ttf_parser::Face::parse(qf.blob.data(), qf.index)
                .ok()
                .and_then(|face| face.glyph_index(ch))
                .is_some_and(|gid| gid.0 != 0)
        });
        if !found {
            return Err(format!(
                "missing glyph (tofu) for '{ch}' (U+{:04X}) under '{family}' + fallbacks",
                ch as u32
            ));
        }
    }
    Ok(())
}
