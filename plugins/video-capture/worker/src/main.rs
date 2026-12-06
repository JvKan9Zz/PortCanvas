//! PortCanvas Video Capture Worker (`pc-worker-v1`)
//! Native low-latency Windows MediaFoundation capture card / webcam worker.
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const FRAME_MAGIC: &[u8; 4] = b"PCFR";
const ALL_FORMATS_LABEL: &str = "全部格式";

#[derive(Clone, Debug)]
struct CaptureMode {
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
    format_name: String,
    native_index: u32,
}

impl CaptureMode {
    fn fps(&self) -> f64 {
        if self.fps_den == 0 {
            30.0
        } else {
            self.fps_num as f64 / self.fps_den as f64
        }
    }

    fn label(&self) -> String {
        format!(
            "{}×{} @ {:.0} FPS ({})",
            self.width,
            self.height,
            self.fps().round(),
            self.format_name
        )
    }
}

#[derive(Clone, Debug)]
struct CaptureDevice {
    name: String,
    symlink: String,
    modes: Vec<CaptureMode>,
}

fn format_priority(fmt: &str) -> u32 {
    match fmt {
        "NV12" => 10,
        "YUY2" => 9,
        "RGB24" => 8,
        "RGB32" | "ARGB32" => 7,
        "UYVY" => 6,
        "I420" | "IYUV" => 5,
        "P010" => 4,
        "MJPEG" => 3,
        "H264" => 2,
        "HEVC" => 1,
        _ => 0,
    }
}

fn subtype_label_from_parts(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> String {
    const MF_VIDEO_TAIL: [u8; 8] = [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71];
    if data2 == 0x0000 && data3 == 0x0010 && data4 == MF_VIDEO_TAIL {
        match data1 {
            20 => return "RGB24".into(),
            21 => return "ARGB32".into(),
            22 => return "RGB32".into(),
            23 => return "RGB565".into(),
            24 => return "RGB555".into(),
            _ => {}
        }
        let bytes = data1.to_le_bytes();
        if bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b' ') {
            let fourcc = String::from_utf8_lossy(&bytes).trim().to_ascii_uppercase();
            return match fourcc.as_str() {
                "MJPG" => "MJPEG".into(),
                "IYUV" => "I420".into(),
                other if !other.is_empty() => other.to_owned(),
                _ => format!("{data1:08X}"),
            };
        }
    }
    format!("{data1:08X}")
}

fn distinct_formats(modes: &[CaptureMode]) -> Vec<String> {
    let mut unique: BTreeSet<String> = BTreeSet::new();
    for m in modes {
        unique.insert(m.format_name.clone());
    }
    let mut list: Vec<String> = unique.into_iter().collect();
    list.sort_by(|a, b| format_priority(b).cmp(&format_priority(a)).then_with(|| a.cmp(b)));
    list
}

fn filter_modes<'a>(modes: &'a [CaptureMode], pixel_format_filter: Option<&str>) -> Vec<&'a CaptureMode> {
    match pixel_format_filter {
        Some(fmt) => modes.iter().filter(|m| m.format_name == fmt).collect(),
        None => modes.iter().collect(),
    }
}

struct FrameSender {
    stream: TcpStream,
}

impl FrameSender {
    fn connect(addr: &str, token: &str) -> Result<Self> {
        let mut stream = TcpStream::connect(addr)?;
        let _ = stream.set_nodelay(true);
        stream.write_all(token.as_bytes())?;
        stream.flush()?;
        Ok(Self { stream })
    }

    fn send_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
        let mut header = [0u8; 20];
        header[0..4].copy_from_slice(FRAME_MAGIC);
        header[4..8].copy_from_slice(&width.to_le_bytes());
        header[8..12].copy_from_slice(&height.to_le_bytes());
        header[12] = 1; // RGBA8
        header[16..20].copy_from_slice(&(rgba.len() as u32).to_le_bytes());
        self.stream.write_all(&header)?;
        self.stream.write_all(rgba)?;
        Ok(())
    }
}

fn emit(out: &Arc<Mutex<io::Stdout>>, value: Value) {
    if let Ok(mut guard) = out.lock() {
        let _ = serde_json::to_writer(&mut *guard, &value);
        let _ = guard.write_all(b"\n");
        let _ = guard.flush();
    }
}

fn emit_patch(out: &Arc<Mutex<io::Stdout>>, patch: Value) {
    emit(out, json!({"type": "state_patch", "patch": patch}));
}

#[inline]
fn yuv_to_rgb(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let c = (y as i32) - 16;
    let d = (u as i32) - 128;
    let e = (v as i32) - 128;
    let r = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
    let g = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
    let b = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
    (r, g, b)
}

fn bgra_to_rgba_into(src: &[u8], width: usize, height: usize, stride: isize, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 255);
    let abs_stride = stride.unsigned_abs().max(width * 4);
    let bottom_up = stride < 0;
    for y in 0..height {
        let src_row_idx = if bottom_up { height - 1 - y } else { y };
        let src_start = src_row_idx * abs_stride;
        if src_start + width * 4 > src.len() {
            break;
        }
        let srow = &src[src_start..src_start + width * 4];
        let drow = &mut dst[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let si = x * 4;
            drow[si] = srow[si + 2];
            drow[si + 1] = srow[si + 1];
            drow[si + 2] = srow[si];
            drow[si + 3] = 255;
        }
    }
}

fn bgr24_to_rgba_into(src: &[u8], width: usize, height: usize, stride: isize, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 255);
    let abs_stride = stride.unsigned_abs().max(width * 3);
    let bottom_up = stride < 0;
    for y in 0..height {
        let src_row_idx = if bottom_up { height - 1 - y } else { y };
        let src_start = src_row_idx * abs_stride;
        if src_start + width * 3 > src.len() {
            break;
        }
        let srow = &src[src_start..src_start + width * 3];
        let drow = &mut dst[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let si = x * 3;
            let di = x * 4;
            drow[di] = srow[si + 2];
            drow[di + 1] = srow[si + 1];
            drow[di + 2] = srow[si];
            drow[di + 3] = 255;
        }
    }
}

fn yuy2_to_rgba_into(src: &[u8], width: usize, height: usize, stride: isize, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 255);
    let abs_stride = stride.unsigned_abs().max(width * 2);
    for y in 0..height {
        let src_start = y * abs_stride;
        if src_start + width * 2 > src.len() {
            break;
        }
        let srow = &src[src_start..src_start + width * 2];
        let drow = &mut dst[y * width * 4..(y + 1) * width * 4];
        let pairs = width / 2;
        for p in 0..pairs {
            let si = p * 4;
            let y0 = srow[si];
            let u = srow[si + 1];
            let y1 = srow[si + 2];
            let v = srow[si + 3];
            let (r0, g0, b0) = yuv_to_rgb(y0, u, v);
            let (r1, g1, b1) = yuv_to_rgb(y1, u, v);
            let di = p * 8;
            drow[di] = r0;
            drow[di + 1] = g0;
            drow[di + 2] = b0;
            drow[di + 3] = 255;
            drow[di + 4] = r1;
            drow[di + 5] = g1;
            drow[di + 6] = b1;
            drow[di + 7] = 255;
        }
    }
}

fn uyvy_to_rgba_into(src: &[u8], width: usize, height: usize, stride: isize, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 255);
    let abs_stride = stride.unsigned_abs().max(width * 2);
    for y in 0..height {
        let src_start = y * abs_stride;
        if src_start + width * 2 > src.len() {
            break;
        }
        let srow = &src[src_start..src_start + width * 2];
        let drow = &mut dst[y * width * 4..(y + 1) * width * 4];
        let pairs = width / 2;
        for p in 0..pairs {
            let si = p * 4;
            let u = srow[si];
            let y0 = srow[si + 1];
            let v = srow[si + 2];
            let y1 = srow[si + 3];
            let (r0, g0, b0) = yuv_to_rgb(y0, u, v);
            let (r1, g1, b1) = yuv_to_rgb(y1, u, v);
            let di = p * 8;
            drow[di] = r0;
            drow[di + 1] = g0;
            drow[di + 2] = b0;
            drow[di + 3] = 255;
            drow[di + 4] = r1;
            drow[di + 5] = g1;
            drow[di + 6] = b1;
            drow[di + 7] = 255;
        }
    }
}

fn nv12_to_rgba_into(src: &[u8], width: usize, height: usize, stride: isize, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 255);
    let y_stride = stride.unsigned_abs().max(width);
    let uv_offset = y_stride * height;
    if uv_offset + y_stride * (height / 2) > src.len() {
        return;
    }
    for y in 0..height {
        let y_row = &src[y * y_stride..y * y_stride + width];
        let uv_row_start = uv_offset + (y / 2) * y_stride;
        let uv_row = &src[uv_row_start..uv_row_start + width];
        let drow = &mut dst[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let u = uv_row[(x & !1).min(width.saturating_sub(2))];
            let v = uv_row[((x & !1) + 1).min(width.saturating_sub(1))];
            let (r, g, b) = yuv_to_rgb(y_row[x], u, v);
            let di = x * 4;
            drow[di] = r;
            drow[di + 1] = g;
            drow[di + 2] = b;
            drow[di + 3] = 255;
        }
    }
}

fn i420_to_rgba_into(src: &[u8], width: usize, height: usize, stride: isize, dst: &mut Vec<u8>) {
    dst.resize(width * height * 4, 255);
    let y_stride = stride.unsigned_abs().max(width);
    let uv_stride = (y_stride / 2).max(width / 2);
    let u_offset = y_stride * height;
    let v_offset = u_offset + uv_stride * (height / 2);
    if v_offset + uv_stride * (height / 2) > src.len() {
        return;
    }
    for y in 0..height {
        let y_row = &src[y * y_stride..y * y_stride + width];
        let u_row = &src[u_offset + (y / 2) * uv_stride..];
        let v_row = &src[v_offset + (y / 2) * uv_stride..];
        let drow = &mut dst[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let cx = x / 2;
            let (r, g, b) = yuv_to_rgb(y_row[x], u_row[cx], v_row[cx]);
            let di = x * 4;
            drow[di] = r;
            drow[di + 1] = g;
            drow[di + 2] = b;
            drow[di + 3] = 255;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFormat {
    Bgra32,
    Bgr24,
    Yuy2,
    Uyvy,
    Nv12,
    I420,
}

fn convert_frame_to_rgba(
    fmt: OutputFormat,
    src: &[u8],
    width: usize,
    height: usize,
    stride: isize,
    dst: &mut Vec<u8>,
) {
    match fmt {
        OutputFormat::Bgra32 => bgra_to_rgba_into(src, width, height, stride, dst),
        OutputFormat::Bgr24 => bgr24_to_rgba_into(src, width, height, stride, dst),
        OutputFormat::Yuy2 => yuy2_to_rgba_into(src, width, height, stride, dst),
        OutputFormat::Uyvy => uyvy_to_rgba_into(src, width, height, stride, dst),
        OutputFormat::Nv12 => nv12_to_rgba_into(src, width, height, stride, dst),
        OutputFormat::I420 => i420_to_rgba_into(src, width, height, stride, dst),
    }
}

const COLOR_MODE_AUTO: i64 = 0;
const COLOR_MODE_PASSTHROUGH: i64 = 1;
const COLOR_MODE_YCBCR_709_LIM: i64 = 2;
const COLOR_MODE_YCBCR_601_LIM: i64 = 3;
const COLOR_MODE_YCBCR_709_FULL: i64 = 4;
const COLOR_MODE_SWAP_UV: i64 = 5;
const COLOR_MODE_SWAP_RB: i64 = 6;
const COLOR_MODE_EXPAND_LIMITED: i64 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResolvedColorMode {
    Passthrough,
    YCbCr709Limited,
    YCbCr601Limited,
    YCbCr709Full,
    SwapUv,
    SwapRb,
    ExpandLimited,
}

impl ResolvedColorMode {
    fn from_explicit(mode: i64) -> Option<Self> {
        match mode {
            COLOR_MODE_PASSTHROUGH => Some(Self::Passthrough),
            COLOR_MODE_YCBCR_709_LIM => Some(Self::YCbCr709Limited),
            COLOR_MODE_YCBCR_601_LIM => Some(Self::YCbCr601Limited),
            COLOR_MODE_YCBCR_709_FULL => Some(Self::YCbCr709Full),
            COLOR_MODE_SWAP_UV => Some(Self::SwapUv),
            COLOR_MODE_SWAP_RB => Some(Self::SwapRb),
            COLOR_MODE_EXPAND_LIMITED => Some(Self::ExpandLimited),
            _ => None,
        }
    }

    fn to_mode_index(self) -> i64 {
        match self {
            Self::Passthrough => COLOR_MODE_PASSTHROUGH,
            Self::YCbCr709Limited => COLOR_MODE_YCBCR_709_LIM,
            Self::YCbCr601Limited => COLOR_MODE_YCBCR_601_LIM,
            Self::YCbCr709Full => COLOR_MODE_YCBCR_709_FULL,
            Self::SwapUv => COLOR_MODE_SWAP_UV,
            Self::SwapRb => COLOR_MODE_SWAP_RB,
            Self::ExpandLimited => COLOR_MODE_EXPAND_LIMITED,
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::Passthrough => "原始直通",
            Self::YCbCr709Limited => "YCbCr 709",
            Self::YCbCr601Limited => "YCbCr 601",
            Self::YCbCr709Full => "YCbCr Full",
            Self::SwapUv => "UV 互换",
            Self::SwapRb => "RB 互换",
            Self::ExpandLimited => "色阶扩展",
        }
    }

    fn is_ycbcr(self) -> bool {
        matches!(
            self,
            Self::YCbCr709Limited | Self::YCbCr601Limited | Self::YCbCr709Full
        )
    }
}

fn default_100() -> i64 {
    100
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ColorConfig {
    #[serde(default)]
    color_mode: i64,
    #[serde(default = "default_true")]
    auto_calibrate_on_start: bool,
    #[serde(default = "default_100")]
    pre_sat: i64,
    #[serde(default)]
    pre_bright: i64,
    #[serde(default)]
    brightness: i64,
    #[serde(default = "default_100")]
    contrast: i64,
    #[serde(default = "default_100")]
    saturation: i64,
    #[serde(default)]
    hue: i64,
    #[serde(default)]
    temp_shift: i64,
    #[serde(default)]
    tint_shift: i64,
}

impl Default for ColorConfig {
    fn default() -> Self {
        Self {
            color_mode: COLOR_MODE_AUTO,
            auto_calibrate_on_start: true,
            pre_sat: 100,
            pre_bright: 0,
            brightness: 0,
            contrast: 100,
            saturation: 100,
            hue: 0,
            temp_shift: 0,
            tint_shift: 0,
        }
    }
}

impl ColorConfig {
    fn passthrough_with_auto_start(auto_calibrate_on_start: bool) -> Self {
        Self {
            color_mode: COLOR_MODE_PASSTHROUGH,
            auto_calibrate_on_start,
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn passthrough() -> Self {
        Self::passthrough_with_auto_start(true)
    }

    fn clamped(mut self) -> Self {
        self.color_mode = self.color_mode.clamp(COLOR_MODE_AUTO, COLOR_MODE_EXPAND_LIMITED);
        self.pre_sat = self.pre_sat.clamp(80, 180);
        self.pre_bright = self.pre_bright.clamp(-30, 40);
        self.brightness = self.brightness.clamp(-50, 50);
        self.contrast = self.contrast.clamp(50, 150);
        self.saturation = self.saturation.clamp(0, 200);
        self.hue = self.hue.clamp(-180, 180);
        self.temp_shift = self.temp_shift.clamp(-40, 40);
        self.tint_shift = self.tint_shift.clamp(-40, 40);
        self
    }

    fn has_fine_tune(&self) -> bool {
        self.brightness != 0
            || self.contrast != 100
            || self.saturation != 100
            || self.hue != 0
            || self.temp_shift != 0
            || self.tint_shift != 0
    }

    fn summary_texts(&self, auto_resolved: Option<ResolvedColorMode>) -> (String, String) {
        let mode_text = if self.color_mode == COLOR_MODE_AUTO {
            match auto_resolved {
                Some(m) => format!("自动 · {}", m.short_label()),
                None => "自动待机".to_owned(),
            }
        } else {
            ResolvedColorMode::from_explicit(self.color_mode)
                .unwrap_or(ResolvedColorMode::Passthrough)
                .short_label()
                .to_owned()
        };

        let resolved = if self.color_mode == COLOR_MODE_AUTO {
            auto_resolved.unwrap_or(ResolvedColorMode::Passthrough)
        } else {
            ResolvedColorMode::from_explicit(self.color_mode)
                .unwrap_or(ResolvedColorMode::Passthrough)
        };

        let mut parts: Vec<String> = Vec::new();
        if resolved.is_ycbcr() && (self.pre_sat != 100 || self.pre_bright != 0) {
            parts.push(format!("色度 {}%", self.pre_sat));
            parts.push(format!("黑位 {:+}", self.pre_bright));
        }
        if self.has_fine_tune() {
            parts.push("已微调".to_owned());
        }
        let param_text = if parts.is_empty() {
            "标准".to_owned()
        } else {
            parts.join(" · ")
        };
        (mode_text, param_text)
    }

    fn to_state_patch(&self, auto_resolved: Option<ResolvedColorMode>) -> Value {
        let (color_text, param_text) = self.summary_texts(auto_resolved);
        json!({
            "colorMode": self.color_mode,
            "autoCalibrateOnStart": self.auto_calibrate_on_start,
            "preSat": self.pre_sat,
            "preBright": self.pre_bright,
            "brightness": self.brightness,
            "contrast": self.contrast,
            "saturation": self.saturation,
            "hue": self.hue,
            "tempShift": self.temp_shift,
            "tintShift": self.tint_shift,
            "colorText": color_text,
            "colorParamText": param_text
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct AffineColor3x3 {
    m: [[f64; 3]; 3],
    b: [f64; 3],
}

impl AffineColor3x3 {
    fn identity() -> Self {
        Self {
            m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            b: [0.0, 0.0, 0.0],
        }
    }

    fn then(self, next: Self) -> Self {
        let mut m = [[0.0; 3]; 3];
        let mut b = [0.0; 3];
        for i in 0..3 {
            b[i] = next.b[i];
            for k in 0..3 {
                b[i] += next.m[i][k] * self.b[k];
                for j in 0..3 {
                    m[i][j] += next.m[i][k] * self.m[k][j];
                }
            }
        }
        Self { m, b }
    }

    fn pre_procamp_undo(pre_sat_pct: i64, pre_bright: i64) -> Self {
        if pre_sat_pct == 100 && pre_bright == 0 {
            return Self::identity();
        }
        let rgb_to_yuv = Self {
            m: [
                [0.299000, 0.587000, 0.114000],
                [-0.168736, -0.331264, 0.500000],
                [0.500000, -0.418688, -0.081312],
            ],
            b: [0.0, 0.0, 0.0],
        };
        let inv_sat = 100.0 / (pre_sat_pct.clamp(50, 250) as f64);
        let undo = Self {
            m: [[1.0, 0.0, 0.0], [0.0, inv_sat, 0.0], [0.0, 0.0, inv_sat]],
            b: [-(pre_bright as f64), 0.0, 0.0],
        };
        let yuv_to_rgb = Self {
            m: [
                [1.0, 0.0, 1.402000],
                [1.0, -0.344136, -0.714136],
                [1.0, 1.772000, 0.0],
            ],
            b: [0.0, 0.0, 0.0],
        };
        rgb_to_yuv.then(undo).then(yuv_to_rgb)
    }

    /// Converts HDMI YCbCr transmitted on `(R=Cr, G=Y, B=Cb)` lanes into true RGB.
    fn ycbcr_lanes_to_rgb(
        y_scale: f64,
        y0: f64,
        r_cr: f64,
        g_cb: f64,
        g_cr: f64,
        b_cb: f64,
    ) -> Self {
        Self {
            m: [
                [r_cr, y_scale, 0.0],
                [g_cr, y_scale, g_cb],
                [0.0, y_scale, b_cb],
            ],
            b: [
                -y_scale * y0 - 128.0 * r_cr,
                -y_scale * y0 - 128.0 * (g_cr + g_cb),
                -y_scale * y0 - 128.0 * b_cb,
            ],
        }
    }

    fn swap_uv() -> Self {
        let rgb_to_yuv = Self {
            m: [
                [0.299000, 0.587000, 0.114000],
                [-0.168736, -0.331264, 0.500000],
                [0.500000, -0.418688, -0.081312],
            ],
            b: [0.0, 0.0, 0.0],
        };
        let swap = Self {
            m: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
            b: [0.0, 0.0, 0.0],
        };
        let yuv_to_rgb = Self {
            m: [
                [1.0, 0.0, 1.402000],
                [1.0, -0.344136, -0.714136],
                [1.0, 1.772000, 0.0],
            ],
            b: [0.0, 0.0, 0.0],
        };
        rgb_to_yuv.then(swap).then(yuv_to_rgb)
    }

    fn swap_rb() -> Self {
        Self {
            m: [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
            b: [0.0, 0.0, 0.0],
        }
    }

    fn expand_limited_range() -> Self {
        let s = 255.0 / 219.0;
        let off = -16.0 * s;
        Self {
            m: [[s, 0.0, 0.0], [0.0, s, 0.0], [0.0, 0.0, s]],
            b: [off, off, off],
        }
    }

    fn hue_saturation(hue_deg: i64, sat_pct: i64) -> Self {
        if hue_deg == 0 && sat_pct == 100 {
            return Self::identity();
        }
        let rgb_to_709 = Self {
            m: [
                [0.212600, 0.715200, 0.072200],
                [-0.114572, -0.385428, 0.500000],
                [0.500000, -0.454153, -0.045847],
            ],
            b: [0.0, 0.0, 0.0],
        };
        let rad = (hue_deg as f64).to_radians();
        let sat = (sat_pct.clamp(0, 250) as f64) / 100.0;
        let c = rad.cos() * sat;
        let s = rad.sin() * sat;
        let rot = Self {
            m: [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
            b: [0.0, 0.0, 0.0],
        };
        let y709_to_rgb = Self {
            m: [
                [1.0, 0.0, 1.574800],
                [1.0, -0.187324, -0.468124],
                [1.0, 1.855600, 0.0],
            ],
            b: [0.0, 0.0, 0.0],
        };
        rgb_to_709.then(rot).then(y709_to_rgb)
    }

    fn white_balance(temp_shift: i64, tint_shift: i64) -> Self {
        if temp_shift == 0 && tint_shift == 0 {
            return Self::identity();
        }
        let temp = (temp_shift as f64) * 0.006;
        let tint = (tint_shift as f64) * 0.006;
        let r_g = (1.0 + temp + 0.5 * tint).clamp(0.5, 1.5);
        let g_g = (1.0 - tint).clamp(0.5, 1.5);
        let b_g = (1.0 - temp + 0.5 * tint).clamp(0.5, 1.5);
        let luma = (0.2126 * r_g + 0.7152 * g_g + 0.0722 * b_g).max(0.5);
        Self {
            m: [
                [r_g / luma, 0.0, 0.0],
                [0.0, g_g / luma, 0.0],
                [0.0, 0.0, b_g / luma],
            ],
            b: [0.0, 0.0, 0.0],
        }
    }

    fn brightness_contrast(brightness: i64, contrast_pct: i64) -> Self {
        if brightness == 0 && contrast_pct == 100 {
            return Self::identity();
        }
        let c = (contrast_pct.clamp(20, 250) as f64) / 100.0;
        let off = 128.0 * (1.0 - c) + (brightness as f64) * 2.0;
        Self {
            m: [[c, 0.0, 0.0], [0.0, c, 0.0], [0.0, 0.0, c]],
            b: [off, off, off],
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct FixedColorMatrix {
    identity: bool,
    m: [[i32; 3]; 3],
    b: [i32; 3],
}

impl FixedColorMatrix {
    fn from_config(cfg: &ColorConfig, resolved: ResolvedColorMode) -> Self {
        if resolved == ResolvedColorMode::Passthrough && !cfg.has_fine_tune() {
            return Self {
                identity: true,
                m: [[4096, 0, 0], [0, 4096, 0], [0, 0, 4096]],
                b: [2048, 2048, 2048],
            };
        }

        let mut xform = match resolved {
            ResolvedColorMode::Passthrough => AffineColor3x3::identity(),
            ResolvedColorMode::YCbCr709Limited => {
                AffineColor3x3::pre_procamp_undo(cfg.pre_sat, cfg.pre_bright).then(
                    AffineColor3x3::ycbcr_lanes_to_rgb(
                        1.16438356,
                        16.0,
                        1.79274107,
                        -0.21324861,
                        -0.53290933,
                        2.11240179,
                    ),
                )
            }
            ResolvedColorMode::YCbCr601Limited => {
                AffineColor3x3::pre_procamp_undo(cfg.pre_sat, cfg.pre_bright).then(
                    AffineColor3x3::ycbcr_lanes_to_rgb(
                        1.16438356,
                        16.0,
                        1.59602678,
                        -0.39176229,
                        -0.81296765,
                        2.01723214,
                    ),
                )
            }
            ResolvedColorMode::YCbCr709Full => {
                AffineColor3x3::pre_procamp_undo(cfg.pre_sat, cfg.pre_bright).then(
                    AffineColor3x3::ycbcr_lanes_to_rgb(
                        1.0,
                        0.0,
                        1.574800,
                        -0.187324,
                        -0.468124,
                        1.855600,
                    ),
                )
            }
            ResolvedColorMode::SwapUv => AffineColor3x3::swap_uv(),
            ResolvedColorMode::SwapRb => AffineColor3x3::swap_rb(),
            ResolvedColorMode::ExpandLimited => AffineColor3x3::expand_limited_range(),
        };

        if cfg.hue != 0 || cfg.saturation != 100 {
            xform = xform.then(AffineColor3x3::hue_saturation(cfg.hue, cfg.saturation));
        }
        if cfg.temp_shift != 0 || cfg.tint_shift != 0 {
            xform = xform.then(AffineColor3x3::white_balance(cfg.temp_shift, cfg.tint_shift));
        }
        if cfg.brightness != 0 || cfg.contrast != 100 {
            xform = xform.then(AffineColor3x3::brightness_contrast(
                cfg.brightness,
                cfg.contrast,
            ));
        }

        const SCALE: f64 = 4096.0;
        let mut m = [[0i32; 3]; 3];
        let mut b = [0i32; 3];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] = (xform.m[i][j] * SCALE).round() as i32;
            }
            b[i] = (xform.b[i] * SCALE).round() as i32 + 2048;
        }
        Self {
            identity: false,
            m,
            b,
        }
    }

    #[inline]
    fn apply_rgba_in_place(&self, rgba: &mut [u8]) {
        if self.identity {
            return;
        }
        let m00 = self.m[0][0];
        let m01 = self.m[0][1];
        let m02 = self.m[0][2];
        let m10 = self.m[1][0];
        let m11 = self.m[1][1];
        let m12 = self.m[1][2];
        let m20 = self.m[2][0];
        let m21 = self.m[2][1];
        let m22 = self.m[2][2];
        let b0 = self.b[0];
        let b1 = self.b[1];
        let b2 = self.b[2];

        for px in rgba.chunks_exact_mut(4) {
            let r = px[0] as i32;
            let g = px[1] as i32;
            let b = px[2] as i32;
            px[0] = ((m00 * r + m01 * g + m02 * b + b0) >> 12).clamp(0, 255) as u8;
            px[1] = ((m10 * r + m11 * g + m12 * b + b1) >> 12).clamp(0, 255) as u8;
            px[2] = ((m20 * r + m21 * g + m22 * b + b2) >> 12).clamp(0, 255) as u8;
        }
    }
}

fn hist_percentile(hist: &[u32; 256], total: u32, pct: f64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let target = (((total - 1) as f64) * pct.clamp(0.0, 1.0)).round() as u32;
    let mut acc = 0u32;
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc > target {
            return v as f64;
        }
    }
    255.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AutoAlignResult {
    has_content: bool,
    mode: ResolvedColorMode,
    pre_sat: i64,
    pre_bright: i64,
}

fn analyze_raw_frame(
    rgba: &[u8],
    width: usize,
    height: usize,
    detect_limited_range: bool,
) -> AutoAlignResult {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return AutoAlignResult {
            has_content: false,
            mode: ResolvedColorMode::Passthrough,
            pre_sat: 100,
            pre_bright: 0,
        };
    }

    let step = (((width * height) as f64 / 20_000.0).sqrt().floor() as usize).max(1);
    let mut r_hist = [0u32; 256];
    let mut g_hist = [0u32; 256];
    let mut b_hist = [0u32; 256];
    let mut total = 0u32;
    let mut samples: Vec<(u8, u8, u8)> = Vec::with_capacity((width / step + 1) * (height / step + 1));

    let mut y = 0usize;
    while y < height {
        let row_off = y * width * 4;
        let mut x = 0usize;
        while x < width {
            let idx = row_off + x * 4;
            let r = rgba[idx];
            let g = rgba[idx + 1];
            let b = rgba[idx + 2];
            r_hist[r as usize] += 1;
            g_hist[g as usize] += 1;
            b_hist[b as usize] += 1;
            samples.push((r, g, b));
            total += 1;
            x += step;
        }
        y += step;
    }

    if total < 32 {
        return AutoAlignResult {
            has_content: false,
            mode: ResolvedColorMode::Passthrough,
            pre_sat: 100,
            pre_bright: 0,
        };
    }

    let g_p5 = hist_percentile(&g_hist, total, 0.05);
    let g_p95 = hist_percentile(&g_hist, total, 0.95);
    let r_p5 = hist_percentile(&r_hist, total, 0.05);
    let r_p95 = hist_percentile(&r_hist, total, 0.95);
    let b_p5 = hist_percentile(&b_hist, total, 0.05);
    let b_p95 = hist_percentile(&b_hist, total, 0.95);

    let g_span = g_p95 - g_p5;
    let max_span = g_span.max(r_p95 - r_p5).max(b_p95 - b_p5);
    if max_span < 35.0 {
        return AutoAlignResult {
            has_content: false,
            mode: ResolvedColorMode::Passthrough,
            pre_sat: 100,
            pre_bright: 0,
        };
    }

    let dark_thresh = g_p5.max(55.0) as u8;
    let mut dr_hist = [0u32; 256];
    let mut dg_hist = [0u32; 256];
    let mut db_hist = [0u32; 256];
    let mut d_count = 0u32;
    for &(r, g, b) in &samples {
        if g <= dark_thresh {
            dr_hist[r as usize] += 1;
            dg_hist[g as usize] += 1;
            db_hist[b as usize] += 1;
            d_count += 1;
        }
    }
    if d_count < 10 {
        let fallback_thresh = hist_percentile(&g_hist, total, 0.10) as u8;
        for &(r, g, b) in &samples {
            if g <= fallback_thresh {
                dr_hist[r as usize] += 1;
                dg_hist[g as usize] += 1;
                db_hist[b as usize] += 1;
                d_count += 1;
            }
        }
    }
    let d_r = hist_percentile(&dr_hist, d_count, 0.5);
    let d_g = hist_percentile(&dg_hist, d_count, 0.5);
    let d_b = hist_percentile(&db_hist, d_count, 0.5);

    let bright_thresh = g_p95.min(200.0) as u8;
    let mut bright_pts: Vec<(u8, u8, u8)> = Vec::new();
    let mut rb_diff_hist = [0u32; 256];
    for &(r, g, b) in &samples {
        if g >= bright_thresh {
            bright_pts.push((r, g, b));
            rb_diff_hist[r.abs_diff(b) as usize] += 1;
        }
    }
    if bright_pts.len() < 10 {
        let fallback_thresh = hist_percentile(&g_hist, total, 0.90) as u8;
        bright_pts.clear();
        rb_diff_hist = [0u32; 256];
        for &(r, g, b) in &samples {
            if g >= fallback_thresh {
                bright_pts.push((r, g, b));
                rb_diff_hist[r.abs_diff(b) as usize] += 1;
            }
        }
    }
    let rb_p25 = hist_percentile(&rb_diff_hist, bright_pts.len() as u32, 0.25) as u8;
    let mut br_hist = [0u32; 256];
    let mut bg_hist = [0u32; 256];
    let mut bb_hist = [0u32; 256];
    let mut b_count = 0u32;
    for &(r, g, b) in &bright_pts {
        if r.abs_diff(b) <= rb_p25 {
            br_hist[r as usize] += 1;
            bg_hist[g as usize] += 1;
            bb_hist[b as usize] += 1;
            b_count += 1;
        }
    }
    let b_r = hist_percentile(&br_hist, b_count, 0.5);
    let b_g = hist_percentile(&bg_hist, b_count, 0.5);
    let b_b = hist_percentile(&bb_hist, b_count, 0.5);

    let dark_r_ex = d_r - d_g;
    let dark_b_ex = d_b - d_g;
    let bright_g_ex = b_g - 0.5 * (b_r + b_b);
    let rb_span = 0.5 * ((r_p95 - r_p5) + (b_p95 - b_p5));

    // Unmistakable YCbCr-as-RGB signature: dark areas shift strongly magenta (Cr/Cb ~128+),
    // bright neutral areas shift neon-green (Y >> Cr/Cb), and G spans much wider than R/B.
    if dark_r_ex > 45.0
        && dark_b_ex > 45.0
        && (100.0..=205.0).contains(&d_r)
        && (100.0..=205.0).contains(&d_b)
        && bright_g_ex > 25.0
        && g_span > 70.0
        && g_span > rb_span * 1.35
    {
        let mut best_err = f64::MAX;
        let mut best_sat = 100i64;
        let mut best_bright = 0i64;

        let recover = |r: f64, g: f64, b: f64, sat: f64, b_off: f64| -> (f64, f64, f64) {
            let l = 0.299000 * r + 0.587000 * g + 0.114000 * b - b_off;
            let u = (-0.168736 * r - 0.331264 * g + 0.500000 * b) / sat;
            let v = (0.500000 * r - 0.418688 * g - 0.081312 * b) / sat;
            let cr = l + 1.402000 * v;
            let y = l - 0.344136 * u - 0.714136 * v;
            let cb = l + 1.772000 * u;
            (cr, y, cb)
        };

        for sat_pct in (95..=165).step_by(5) {
            let sat = (sat_pct as f64) / 100.0;
            for b_off in -16..=36 {
                let (cr_d, y_d, cb_d) = recover(d_r, d_g, d_b, sat, b_off as f64);
                let (cr_b, y_b, cb_b) = recover(b_r, b_g, b_b, sat, b_off as f64);
                let err_chroma_d = (cr_d - 128.0).powi(2) + (cb_d - 128.0).powi(2);
                let err_chroma_b = (cr_b - 128.0).powi(2) + (cb_b - 128.0).powi(2);
                let err_yd = (14.0 - y_d).max(0.0).powi(2) * 4.0 + (y_d - 34.0).max(0.0).powi(2) * 2.0;
                let err_yb = (215.0 - y_b).max(0.0).powi(2) + (y_b - 245.0).max(0.0).powi(2) * 2.0;
                let reg = ((sat - 1.0) * 5.0).powi(2) + ((b_off as f64) * 0.1).powi(2);
                let total_err = err_chroma_d * 2.0 + err_chroma_b * 2.0 + err_yd + err_yb + reg;
                if total_err < best_err {
                    best_err = total_err;
                    best_sat = sat_pct;
                    best_bright = b_off;
                }
            }
        }

        // Snap near-unity parameters cleanly to 100% / 0
        if (best_sat - 100).abs() <= 5 && best_bright.abs() <= 2 {
            best_sat = 100;
            best_bright = 0;
        }

        return AutoAlignResult {
            has_content: true,
            mode: ResolvedColorMode::YCbCr709Limited,
            pre_sat: best_sat,
            pre_bright: best_bright,
        };
    }

    if detect_limited_range {
        let min_g = g_hist.iter().position(|&c| c > 0).unwrap_or(0);
        let max_g = g_hist.iter().rposition(|&c| c > 0).unwrap_or(255);
        let min_r = r_hist.iter().position(|&c| c > 0).unwrap_or(0);
        let max_r = r_hist.iter().rposition(|&c| c > 0).unwrap_or(255);
        let min_b = b_hist.iter().position(|&c| c > 0).unwrap_or(0);
        let max_b = b_hist.iter().rposition(|&c| c > 0).unwrap_or(255);
        let min_all = min_r.min(min_g).min(min_b);
        let max_all = max_r.max(max_g).max(max_b);
        let g_p1 = hist_percentile(&g_hist, total, 0.01);
        let g_p99 = hist_percentile(&g_hist, total, 0.99);
        if (14..=20).contains(&min_all)
            && (230..=240).contains(&max_all)
            && g_p1 <= 22.0
            && g_p99 >= 229.0
        {
            return AutoAlignResult {
                has_content: true,
                mode: ResolvedColorMode::ExpandLimited,
                pre_sat: 100,
                pre_bright: 0,
            };
        }
    }

    AutoAlignResult {
        has_content: true,
        mode: ResolvedColorMode::Passthrough,
        pre_sat: 100,
        pre_bright: 0,
    }
}

struct ColorSharedState {
    inner: Mutex<ColorRuntime>,
    generation: AtomicU64,
    manual_calibrate_req: AtomicBool,
}

struct ColorRuntime {
    config: ColorConfig,
    auto_resolved: Option<ResolvedColorMode>,
    auto_pending: bool,
    start_calibrate_pending: bool,
    matrix: FixedColorMatrix,
}

impl ColorSharedState {
    fn new(config: ColorConfig) -> Self {
        let cfg = config.clamped();
        let auto_pending = cfg.color_mode == COLOR_MODE_AUTO;
        let resolved = ResolvedColorMode::from_explicit(cfg.color_mode)
            .unwrap_or(ResolvedColorMode::Passthrough);
        let matrix = FixedColorMatrix::from_config(&cfg, resolved);
        Self {
            inner: Mutex::new(ColorRuntime {
                config: cfg,
                auto_resolved: None,
                auto_pending,
                start_calibrate_pending: false,
                matrix,
            }),
            generation: AtomicU64::new(1),
            manual_calibrate_req: AtomicBool::new(false),
        }
    }

    fn auto_calibrate_on_start(&self) -> bool {
        self.inner.lock().unwrap().config.auto_calibrate_on_start
    }

    fn set_config(&self, config: ColorConfig) -> Value {
        let cfg = config.clamped();
        let mut guard = self.inner.lock().unwrap();
        let switching_to_auto =
            cfg.color_mode == COLOR_MODE_AUTO && guard.config.color_mode != COLOR_MODE_AUTO;
        if cfg.color_mode != COLOR_MODE_AUTO {
            guard.auto_resolved = None;
            guard.auto_pending = false;
        } else if switching_to_auto || guard.auto_resolved.is_none() {
            guard.auto_resolved = None;
            guard.auto_pending = true;
        }
        guard.start_calibrate_pending = false;
        let resolved = if cfg.color_mode == COLOR_MODE_AUTO {
            guard.auto_resolved.unwrap_or(ResolvedColorMode::Passthrough)
        } else {
            ResolvedColorMode::from_explicit(cfg.color_mode)
                .unwrap_or(ResolvedColorMode::Passthrough)
        };
        guard.matrix = FixedColorMatrix::from_config(&cfg, resolved);
        guard.config = cfg;
        let patch = guard.config.to_state_patch(guard.auto_resolved);
        self.generation.fetch_add(1, Ordering::Release);
        patch
    }

    fn update_config<F: FnOnce(&mut ColorConfig)>(&self, f: F) -> (ColorConfig, Value) {
        let mut guard = self.inner.lock().unwrap();
        let prev_mode = guard.config.color_mode;
        f(&mut guard.config);
        guard.config = guard.config.clone().clamped();
        if guard.config.color_mode != COLOR_MODE_AUTO {
            guard.auto_resolved = None;
            guard.auto_pending = false;
            if guard.config.color_mode != prev_mode {
                guard.start_calibrate_pending = false;
            }
        } else if prev_mode != COLOR_MODE_AUTO {
            guard.auto_resolved = None;
            guard.auto_pending = true;
        }
        let resolved = if guard.config.color_mode == COLOR_MODE_AUTO {
            guard.auto_resolved.unwrap_or(ResolvedColorMode::Passthrough)
        } else {
            ResolvedColorMode::from_explicit(guard.config.color_mode)
                .unwrap_or(ResolvedColorMode::Passthrough)
        };
        guard.matrix = FixedColorMatrix::from_config(&guard.config, resolved);
        let patch = guard.config.to_state_patch(guard.auto_resolved);
        let cfg = guard.config.clone();
        self.generation.fetch_add(1, Ordering::Release);
        (cfg, patch)
    }

    fn prepare_for_new_capture(&self) -> Option<Value> {
        let mut guard = self.inner.lock().unwrap();
        let mut changed = false;
        if guard.config.auto_calibrate_on_start {
            guard.start_calibrate_pending = true;
            changed = true;
        } else {
            guard.start_calibrate_pending = false;
        }
        if guard.config.color_mode == COLOR_MODE_AUTO {
            guard.auto_resolved = None;
            guard.auto_pending = true;
            guard.matrix =
                FixedColorMatrix::from_config(&guard.config, ResolvedColorMode::Passthrough);
            let patch = guard.config.to_state_patch(None);
            self.generation.fetch_add(1, Ordering::Release);
            return Some(patch);
        }
        if changed {
            self.generation.fetch_add(1, Ordering::Release);
        }
        None
    }

    fn snapshot_matrix(&self) -> (u64, FixedColorMatrix, bool, bool) {
        let gen = self.generation.load(Ordering::Acquire);
        let guard = self.inner.lock().unwrap();
        (
            gen,
            guard.matrix,
            guard.auto_pending,
            guard.start_calibrate_pending,
        )
    }

    fn apply_auto_result(
        &self,
        res: AutoAlignResult,
        manual: bool,
        on_start: bool,
    ) -> (ColorConfig, FixedColorMatrix, Value, String) {
        let mut guard = self.inner.lock().unwrap();
        let keep_auto_mode = !manual && guard.config.color_mode == COLOR_MODE_AUTO;
        if keep_auto_mode {
            guard.auto_resolved = Some(res.mode);
            guard.auto_pending = false;
            guard.start_calibrate_pending = false;
            if res.mode.is_ycbcr() {
                guard.config.pre_sat = res.pre_sat;
                guard.config.pre_bright = res.pre_bright;
            } else {
                guard.config.pre_sat = 100;
                guard.config.pre_bright = 0;
            }
            if on_start {
                guard.config.brightness = 0;
                guard.config.contrast = 100;
                guard.config.saturation = 100;
                guard.config.hue = 0;
                guard.config.temp_shift = 0;
                guard.config.tint_shift = 0;
            }
        } else {
            guard.config.color_mode = res.mode.to_mode_index();
            guard.config.pre_sat = res.pre_sat;
            guard.config.pre_bright = res.pre_bright;
            guard.config.brightness = 0;
            guard.config.contrast = 100;
            guard.config.saturation = 100;
            guard.config.hue = 0;
            guard.config.temp_shift = 0;
            guard.config.tint_shift = 0;
            guard.auto_resolved = None;
            guard.auto_pending = false;
            guard.start_calibrate_pending = false;
        }
        guard.config = guard.config.clone().clamped();
        let resolved = if guard.config.color_mode == COLOR_MODE_AUTO {
            guard.auto_resolved.unwrap_or(ResolvedColorMode::Passthrough)
        } else {
            res.mode
        };
        guard.matrix = FixedColorMatrix::from_config(&guard.config, resolved);
        let patch = guard.config.to_state_patch(guard.auto_resolved);
        let cfg = guard.config.clone();
        let mat = guard.matrix;
        self.generation.fetch_add(1, Ordering::Release);

        let prefix = if on_start && !manual {
            "开启采集已自动校对："
        } else {
            "已自动校对对齐："
        };
        let msg = match res.mode {
            ResolvedColorMode::YCbCr709Limited => {
                if res.pre_sat != 100 || res.pre_bright != 0 {
                    format!(
                        "{prefix}HDMI YCbCr → RGB (BT.709)，色度 {}% / 黑位 {:+}",
                        res.pre_sat, res.pre_bright
                    )
                } else {
                    format!("{prefix}HDMI YCbCr → RGB (BT.709)")
                }
            }
            ResolvedColorMode::ExpandLimited => {
                format!("{prefix}Limited 16–235 → Full 0–255 色阶扩展")
            }
            _ => {
                if on_start && !manual {
                    "开启采集已自动校对：当前画面色彩正常，保持原始直通".to_owned()
                } else {
                    "当前画面色彩分布正常，已保持原始直通".to_owned()
                }
            }
        };
        (cfg, mat, patch, msg)
    }
}

fn color_profiles_path(data_dir: &Path) -> PathBuf {
    data_dir.join("color_profiles.json")
}

fn load_color_profiles(data_dir: Option<&Path>) -> BTreeMap<String, ColorConfig> {
    let Some(dir) = data_dir else {
        return BTreeMap::new();
    };
    let path = color_profiles_path(dir);
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str::<BTreeMap<String, ColorConfig>>(&raw)
        .map(|map| map.into_iter().map(|(k, v)| (k, v.clamped())).collect())
        .unwrap_or_default()
}

fn save_color_profile(data_dir: Option<&Path>, device_key: &str, cfg: &ColorConfig) {
    let Some(dir) = data_dir else {
        return;
    };
    if device_key.is_empty() {
        return;
    }
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut map = load_color_profiles(Some(dir));
    map.insert(device_key.to_owned(), cfg.clone().clamped());
    let path = color_profiles_path(dir);
    let tmp = dir.join("color_profiles.json.tmp");
    if let Ok(text) = serde_json::to_string_pretty(&map) {
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(&tmp, &path).or_else(|_| fs::write(&path, fs::read(&tmp).unwrap_or_default()));
            let _ = fs::remove_file(&tmp);
        }
    }
}

fn device_profile_key(dev: &CaptureDevice) -> String {
    if !dev.symlink.is_empty() {
        dev.symlink.clone()
    } else {
        dev.name.clone()
    }
}

#[cfg(windows)]
mod mf {
    use super::*;
    use windows::{
        core::{Interface, GUID, PWSTR},
        Win32::{
            Media::MediaFoundation::{
                IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType,
                IMFSourceReader, MFCreateAttributes, MFCreateSourceReaderFromMediaSource,
                MFEnumDeviceSources, MFShutdown, MFStartup, MFVideoFormat_ARGB32,
                MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_I420, MFVideoFormat_IYUV,
                MFVideoFormat_MJPG, MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoFormat_RGB24,
                MFVideoFormat_RGB32, MFVideoFormat_RGB555, MFVideoFormat_RGB565,
                MFVideoFormat_UYVY, MFVideoFormat_YUY2, MFVideoFormat_YV12, MFMediaType_Video,
                MFSTARTUP_NOSOCKET, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_LOW_LATENCY,
                MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
                MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                MF_VERSION,
            },
            System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED},
        },
    };

    struct ComMfGuard;
    impl ComMfGuard {
        fn init() -> Result<Self> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;
            }
            Ok(Self)
        }
    }
    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                CoUninitialize();
            }
        }
    }

    fn subtype_label(guid: GUID) -> String {
        if guid == MFVideoFormat_MJPG {
            "MJPEG".into()
        } else if guid == MFVideoFormat_NV12 {
            "NV12".into()
        } else if guid == MFVideoFormat_YUY2 {
            "YUY2".into()
        } else if guid == MFVideoFormat_UYVY {
            "UYVY".into()
        } else if guid == MFVideoFormat_I420 || guid == MFVideoFormat_IYUV {
            "I420".into()
        } else if guid == MFVideoFormat_YV12 {
            "YV12".into()
        } else if guid == MFVideoFormat_RGB32 {
            "RGB32".into()
        } else if guid == MFVideoFormat_ARGB32 {
            "ARGB32".into()
        } else if guid == MFVideoFormat_RGB24 {
            "RGB24".into()
        } else if guid == MFVideoFormat_RGB565 {
            "RGB565".into()
        } else if guid == MFVideoFormat_RGB555 {
            "RGB555".into()
        } else if guid == MFVideoFormat_H264 {
            "H264".into()
        } else if guid == MFVideoFormat_HEVC {
            "HEVC".into()
        } else if guid == MFVideoFormat_P010 {
            "P010".into()
        } else {
            subtype_label_from_parts(guid.data1, guid.data2, guid.data3, guid.data4)
        }
    }

    fn output_format_for_guid(guid: GUID) -> Option<OutputFormat> {
        if guid == MFVideoFormat_RGB32 || guid == MFVideoFormat_ARGB32 {
            Some(OutputFormat::Bgra32)
        } else if guid == MFVideoFormat_RGB24 {
            Some(OutputFormat::Bgr24)
        } else if guid == MFVideoFormat_YUY2 {
            Some(OutputFormat::Yuy2)
        } else if guid == MFVideoFormat_UYVY {
            Some(OutputFormat::Uyvy)
        } else if guid == MFVideoFormat_NV12 {
            Some(OutputFormat::Nv12)
        } else if guid == MFVideoFormat_I420 || guid == MFVideoFormat_IYUV {
            Some(OutputFormat::I420)
        } else {
            None
        }
    }

    fn get_string_attr(attrs: &IMFAttributes, key: &GUID) -> Option<String> {
        unsafe {
            let mut ptr = PWSTR::null();
            let mut len = 0u32;
            if attrs.GetAllocatedString(key, &mut ptr, &mut len).is_ok() && !ptr.is_null() {
                let slice = std::slice::from_raw_parts(ptr.0, len as usize);
                let text = String::from_utf16_lossy(slice);
                CoTaskMemFree(Some(ptr.0 as *const _));
                return Some(text);
            }
        }
        None
    }

    fn enumerate_modes(source: &IMFMediaSource) -> Vec<CaptureMode> {
        let mut seen: BTreeMap<(u32, u32, u32, String), CaptureMode> = BTreeMap::new();
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            if MFCreateAttributes(&mut attrs, 2).is_err() {
                return Vec::new();
            }
            let Some(attrs) = attrs else {
                return Vec::new();
            };
            let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            let Ok(reader) = MFCreateSourceReaderFromMediaSource(source, &attrs) else {
                return Vec::new();
            };
            for idx in 0..512u32 {
                let Ok(mt) =
                    reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, idx)
                else {
                    break;
                };
                let Ok(size) = mt.GetUINT64(&MF_MT_FRAME_SIZE) else {
                    continue;
                };
                let width = (size >> 32) as u32;
                let height = (size & 0xFFFF_FFFF) as u32;
                if width == 0 || height == 0 || width > 4096 || height > 2160 {
                    continue;
                }
                let rate = mt.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or((30u64 << 32) | 1);
                let fps_num = (rate >> 32) as u32;
                let fps_den = ((rate & 0xFFFF_FFFF) as u32).max(1);
                let fps_int = ((fps_num as f64) / (fps_den as f64)).round() as u32;
                if fps_int == 0 || fps_int > 240 {
                    continue;
                }
                let subtype = mt.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
                let fmt = subtype_label(subtype);
                let key = (width, height, fps_int, fmt.clone());
                seen.entry(key).or_insert(CaptureMode {
                    width,
                    height,
                    fps_num,
                    fps_den,
                    format_name: fmt,
                    native_index: idx,
                });
            }
        }
        let mut modes: Vec<CaptureMode> = seen.into_values().collect();
        modes.sort_by(|a, b| {
            let rank = |m: &CaptureMode| -> (u32, u64, u32) {
                let fps = m.fps().round() as u32;
                let preferred = if m.width == 1920 && m.height == 1080 && fps >= 59 {
                    3
                } else if m.width == 1280 && m.height == 720 && fps >= 59 {
                    2
                } else if m.width == 1920 && m.height == 1080 {
                    1
                } else {
                    0
                };
                (
                    preferred,
                    (m.width as u64) * (m.height as u64) * (fps as u64),
                    format_priority(&m.format_name),
                )
            };
            rank(b).cmp(&rank(a))
        });
        modes
    }

    pub fn list_devices() -> Result<Vec<CaptureDevice>> {
        let _guard = ComMfGuard::init()?;
        let mut devices = Vec::new();
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes failed"))?;
            attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFEnumDeviceSources(&attrs, &mut activates_ptr, &mut count)?;
            if !activates_ptr.is_null() && count > 0 {
                let slice = std::slice::from_raw_parts(activates_ptr, count as usize);
                for act in slice.iter().flatten() {
                    let act_attrs: IMFAttributes = act.cast()?;
                    let name = get_string_attr(&act_attrs, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                        .unwrap_or_else(|| "Video Capture Device".into());
                    let symlink = get_string_attr(
                        &act_attrs,
                        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                    )
                    .unwrap_or_default();
                    let modes = act
                        .ActivateObject::<IMFMediaSource>()
                        .ok()
                        .map(|src| {
                            let m = enumerate_modes(&src);
                            let _ = src.Shutdown();
                            m
                        })
                        .unwrap_or_default();
                    devices.push(CaptureDevice {
                        name,
                        symlink,
                        modes,
                    });
                }
                CoTaskMemFree(Some(activates_ptr as *const _));
            }
        }
        Ok(devices)
    }

    fn activate_by_symlink(symlink: &str) -> Result<IMFMediaSource> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes failed"))?;
            attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFEnumDeviceSources(&attrs, &mut activates_ptr, &mut count)?;
            let mut found = None;
            if !activates_ptr.is_null() && count > 0 {
                let slice = std::slice::from_raw_parts(activates_ptr, count as usize);
                for act in slice.iter().flatten() {
                    let act_attrs: IMFAttributes = act.cast()?;
                    let link = get_string_attr(
                        &act_attrs,
                        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                    )
                    .unwrap_or_default();
                    if link == symlink {
                        found = Some(act.ActivateObject::<IMFMediaSource>()?);
                        break;
                    }
                }
                CoTaskMemFree(Some(activates_ptr as *const _));
            }
            found.ok_or_else(|| anyhow!("未找到所选视频采集设备，请刷新设备列表。"))
        }
    }

    pub fn run_capture(
        symlink: String,
        device_key: String,
        data_dir: Option<PathBuf>,
        mode: Option<CaptureMode>,
        frame_addr: String,
        frame_token: String,
        stop: Arc<AtomicBool>,
        color_state: Arc<ColorSharedState>,
        out: Arc<Mutex<io::Stdout>>,
    ) -> Result<()> {
        let _guard = ComMfGuard::init()?;
        let source = activate_by_symlink(&symlink)?;
        let reader: IMFSourceReader = unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 4)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes failed"))?;
            let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            MFCreateSourceReaderFromMediaSource(&source, &attrs)?
        };

        let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let fmt_label = mode
            .as_ref()
            .map(|m| m.format_name.clone())
            .unwrap_or_else(|| "AUTO".into());

        let mut output_fmt = OutputFormat::Bgra32;
        unsafe {
            let mut native_mt = None;
            if let Some(m) = &mode {
                if let Ok(native) = reader.GetNativeMediaType(stream_idx, m.native_index) {
                    let _ = reader.SetCurrentMediaType(stream_idx, None, &native);
                    native_mt = Some(native);
                }
            }
            let out_type: IMFMediaType =
                windows::Win32::Media::MediaFoundation::MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            if let Some(m) = &mode {
                let packed_size = ((m.width as u64) << 32) | (m.height as u64);
                let _ = out_type.SetUINT64(&MF_MT_FRAME_SIZE, packed_size);
                let packed_rate = ((m.fps_num as u64) << 32) | (m.fps_den as u64);
                let _ = out_type.SetUINT64(&MF_MT_FRAME_RATE, packed_rate);
            }
            if reader.SetCurrentMediaType(stream_idx, None, &out_type).is_err() {
                // Some MediaFoundation color converters reject explicit frame-rate overrides on output types.
                let simple_rgb: IMFMediaType =
                    windows::Win32::Media::MediaFoundation::MFCreateMediaType()?;
                simple_rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                simple_rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                if reader.SetCurrentMediaType(stream_idx, None, &simple_rgb).is_err() {
                    if let Some(native) = &native_mt {
                        let native_sub = native.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
                        if let Some(direct) = output_format_for_guid(native_sub) {
                            reader.SetCurrentMediaType(stream_idx, None, native)?;
                            output_fmt = direct;
                        } else {
                            return Err(anyhow!(
                                "设备格式 {fmt_label} 无法转换为 RGB32，请切换其他采集格式。"
                            ));
                        }
                    } else {
                        return Err(anyhow!("无法配置视频采集输出格式（RGB32）。"));
                    }
                }
            }
        }

        let current_mt = unsafe { reader.GetCurrentMediaType(stream_idx)? };
        if let Ok(actual_sub) = unsafe { current_mt.GetGUID(&MF_MT_SUBTYPE) } {
            if let Some(actual_fmt) = output_format_for_guid(actual_sub) {
                output_fmt = actual_fmt;
            }
        }
        let packed_size = unsafe { current_mt.GetUINT64(&MF_MT_FRAME_SIZE)? };
        let mut width = (packed_size >> 32) as u32;
        let mut height = (packed_size & 0xFFFF_FFFF) as u32;
        let fallback_stride = match output_fmt {
            OutputFormat::Bgra32 => (width * 4) as isize,
            OutputFormat::Bgr24 => (width * 3) as isize,
            OutputFormat::Yuy2 | OutputFormat::Uyvy => (width * 2) as isize,
            OutputFormat::Nv12 | OutputFormat::I420 => width as isize,
        };
        let mut default_stride = unsafe {
            current_mt
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| v as i32 as isize)
                .unwrap_or(fallback_stride)
        };

        let mut sender = FrameSender::connect(&frame_addr, &frame_token)?;
        emit_patch(
            &out,
            json!({
                "active": true,
                "loading": false,
                "status": "采集中",
                "statusPhase": 2,
                "resolutionText": format!("{width} × {height}"),
                "pixelFormatText": fmt_label,
                "modeSummary": format!("{width}×{height} · {fmt_label}"),
                "footerStatus": format!("实时采集中 · {width}×{height} ({fmt_label})")
            }),
        );

        if let Some(patch) = color_state.prepare_for_new_capture() {
            emit_patch(&out, patch);
        }
        let (mut cached_gen, mut cached_matrix, mut auto_pending, mut start_calib_pending) =
            color_state.snapshot_matrix();
        let capture_started = Instant::now();
        let mut frame_index = 0u64;
        let mut last_auto_probe_frame: Option<u64> = None;

        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        let mut meter_start = Instant::now();
        let mut meter_frames = 0u32;

        while !stop.load(Ordering::Relaxed) {
            let mut flags = 0u32;
            let mut sample = None;
            let res = unsafe {
                reader.ReadSample(
                    stream_idx,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample),
                )
            };
            if res.is_err() {
                break;
            }
            if flags & 0x100 != 0 {
                if let Ok(mt) = unsafe { reader.GetCurrentMediaType(stream_idx) } {
                    if let Ok(actual_sub) = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) } {
                        if let Some(actual_fmt) = output_format_for_guid(actual_sub) {
                            output_fmt = actual_fmt;
                        }
                    }
                    if let Ok(ps) = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) } {
                        width = (ps >> 32) as u32;
                        height = (ps & 0xFFFF_FFFF) as u32;
                    }
                    if let Ok(st) = unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
                        default_stride = st as i32 as isize;
                    }
                }
            }
            let Some(sample) = sample else {
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            let Ok(buffer) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
                continue;
            };

            let copied = if matches!(output_fmt, OutputFormat::Bgra32 | OutputFormat::Bgr24) {
                if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
                    let mut scan0: *mut u8 = std::ptr::null_mut();
                    let mut pitch = 0i32;
                    if unsafe { buf2d.Lock2D(&mut scan0, &mut pitch) }.is_ok() && !scan0.is_null() {
                        let abs_pitch = pitch.unsigned_abs() as usize;
                        let total = abs_pitch * (height as usize);
                        let src = if pitch >= 0 {
                            unsafe { std::slice::from_raw_parts(scan0, total) }
                        } else {
                            let start = unsafe {
                                scan0.sub(abs_pitch * ((height as usize).saturating_sub(1)))
                            };
                            unsafe { std::slice::from_raw_parts(start, total) }
                        };
                        convert_frame_to_rgba(
                            output_fmt,
                            src,
                            width as usize,
                            height as usize,
                            pitch as isize,
                            &mut rgba,
                        );
                        unsafe {
                            let _ = buf2d.Unlock2D();
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    lock_and_convert(&buffer, output_fmt, width, height, default_stride, &mut rgba)
                }
            } else {
                lock_and_convert(&buffer, output_fmt, width, height, default_stride, &mut rgba)
            };

            if copied {
                let current_gen = color_state.generation.load(Ordering::Acquire);
                if current_gen != cached_gen {
                    let snap = color_state.snapshot_matrix();
                    cached_gen = snap.0;
                    cached_matrix = snap.1;
                    auto_pending = snap.2;
                    start_calib_pending = snap.3;
                }

                let manual_req = color_state
                    .manual_calibrate_req
                    .swap(false, Ordering::AcqRel);
                let warmed_up =
                    capture_started.elapsed() >= Duration::from_millis(350) && frame_index >= 2;
                let due_auto_probe = (start_calib_pending || auto_pending)
                    && warmed_up
                    && last_auto_probe_frame.is_none_or(|prev| frame_index >= prev + 8);
                if manual_req || due_auto_probe {
                    if !manual_req {
                        last_auto_probe_frame = Some(frame_index);
                    }
                    let detect_limited = manual_req || start_calib_pending;
                    let result =
                        analyze_raw_frame(&rgba, width as usize, height as usize, detect_limited);
                    if manual_req {
                        if !result.has_content {
                            emit(
                                &out,
                                json!({"type": "notify", "message": "当前画面过暗或纯色，请在有正常内容时重试一键校对"}),
                            );
                        } else {
                            let (cfg, mat, patch, msg) =
                                color_state.apply_auto_result(result, true, false);
                            cached_matrix = mat;
                            cached_gen = color_state.generation.load(Ordering::Acquire);
                            auto_pending = false;
                            start_calib_pending = false;
                            save_color_profile(data_dir.as_deref(), &device_key, &cfg);
                            emit_patch(&out, patch);
                            emit(&out, json!({"type": "notify", "message": msg}));
                        }
                    } else if result.has_content {
                        let on_start = start_calib_pending;
                        let (cfg, mat, patch, msg) =
                            color_state.apply_auto_result(result, false, on_start);
                        cached_matrix = mat;
                        cached_gen = color_state.generation.load(Ordering::Acquire);
                        auto_pending = false;
                        start_calib_pending = false;
                        if on_start {
                            save_color_profile(data_dir.as_deref(), &device_key, &cfg);
                            emit(&out, json!({"type": "notify", "message": msg}));
                        }
                        emit_patch(&out, patch);
                    }
                }

                cached_matrix.apply_rgba_in_place(&mut rgba);
                frame_index = frame_index.wrapping_add(1);

                if sender.send_rgba(width, height, &rgba).is_err() {
                    break;
                }
                meter_frames += 1;
                if meter_start.elapsed() >= Duration::from_millis(500) {
                    let fps = meter_frames as f64 / meter_start.elapsed().as_secs_f64();
                    meter_start = Instant::now();
                    meter_frames = 0;
                    emit_patch(
                        &out,
                        json!({
                            "resolutionText": format!("{width} × {height}"),
                            "fpsText": format!("{fps:.1} FPS"),
                            "modeSummary": format!("{width}×{height} · {fps:.1} FPS · {fmt_label}"),
                            "footerStatus": format!("实时采集中 · {width}×{height} @ {fps:.1} FPS ({fmt_label})")
                        }),
                    );
                }
            }
        }
        unsafe {
            let _ = source.Shutdown();
        }
        Ok(())
    }

    fn lock_and_convert(
        buffer: &windows::Win32::Media::MediaFoundation::IMFMediaBuffer,
        output_fmt: OutputFormat,
        width: u32,
        height: u32,
        stride: isize,
        rgba: &mut Vec<u8>,
    ) -> bool {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if unsafe { buffer.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() && !ptr.is_null() {
            let src = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
            convert_frame_to_rgba(
                output_fmt,
                src,
                width as usize,
                height as usize,
                stride,
                rgba,
            );
            unsafe {
                let _ = buffer.Unlock();
            }
            true
        } else {
            false
        }
    }
}

#[cfg(not(windows))]
mod mf {
    use super::*;
    pub fn list_devices() -> Result<Vec<CaptureDevice>> {
        Ok(Vec::new())
    }
    pub fn run_capture(
        _symlink: String,
        _device_key: String,
        _data_dir: Option<PathBuf>,
        _mode: Option<CaptureMode>,
        _frame_addr: String,
        _frame_token: String,
        _stop: Arc<AtomicBool>,
        _color_state: Arc<ColorSharedState>,
        _out: Arc<Mutex<io::Stdout>>,
    ) -> Result<()> {
        Err(anyhow!("当前平台暂不支持 Windows MediaFoundation 视频采集。"))
    }
}

fn selected_format_name(
    devices: &[CaptureDevice],
    device_index: usize,
    pixel_format_index: usize,
) -> Option<String> {
    if pixel_format_index == 0 {
        return None;
    }
    let dev = devices.get(device_index)?;
    distinct_formats(&dev.modes).get(pixel_format_index - 1).cloned()
}

fn resolve_pixel_format_index_for_device(
    devices: &[CaptureDevice],
    device_index: usize,
    preferred_format: Option<&str>,
) -> usize {
    let Some(target) = preferred_format else {
        return 0;
    };
    let Some(dev) = devices.get(device_index) else {
        return 0;
    };
    distinct_formats(&dev.modes)
        .iter()
        .position(|f| f == target)
        .map(|pos| pos + 1)
        .unwrap_or(0)
}

fn transform_summary(rotation: i64, flip_h: bool, flip_v: bool) -> String {
    let mut parts = vec![format!("{rotation}°")];
    if flip_h {
        parts.push("水平翻转".into());
    }
    if flip_v {
        parts.push("垂直翻转".into());
    }
    parts.join(" · ")
}

fn value_as_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_f64().map(|f| f.round() as i64))
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()).map(|f| f.round() as i64))
}

fn main() {
    let out = Arc::new(Mutex::new(io::stdout()));
    let color_state = Arc::new(ColorSharedState::new(ColorConfig::default()));
    let mut data_dir: Option<PathBuf> = None;
    let mut devices: Vec<CaptureDevice> = Vec::new();
    let mut device_index: usize = 0;
    let mut pixel_format_index: usize = 0;
    let mut format_index: usize = 0;
    let mut rotation: i64 = 0;
    let mut flip_h = false;
    let mut flip_v = false;
    let mut frame_addr = String::new();
    let mut frame_token = String::new();
    let mut active_stop: Option<Arc<AtomicBool>> = None;
    let mut active_thread: Option<thread::JoinHandle<()>> = None;

    let sync_device_color_profile = |devices: &[CaptureDevice],
                                     device_index: usize,
                                     data_dir: Option<&Path>,
                                     color_state: &Arc<ColorSharedState>,
                                     out: &Arc<Mutex<io::Stdout>>| {
        let cfg = devices
            .get(device_index)
            .map(|dev| {
                let key = device_profile_key(dev);
                let profiles = load_color_profiles(data_dir);
                profiles.get(&key).cloned().unwrap_or_default()
            })
            .unwrap_or_default();
        let patch = color_state.set_config(cfg);
        emit_patch(out, patch);
    };

    let stop_capture = |active_stop: &mut Option<Arc<AtomicBool>>,
                        active_thread: &mut Option<thread::JoinHandle<()>>,
                        out: &Arc<Mutex<io::Stdout>>| {
        if let Some(stop) = active_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = active_thread.take() {
            let _ = handle.join();
        }
        emit_patch(
            out,
            json!({
                "active": false,
                "loading": false,
                "status": "未采集",
                "statusPhase": 0,
                "fpsText": "—",
                "footerStatus": "采集已停止"
            }),
        );
    };

    let push_devices = |devices: &[CaptureDevice],
                        device_index: &mut usize,
                        pixel_format_index: &mut usize,
                        format_index: &mut usize,
                        out: &Arc<Mutex<io::Stdout>>| {
        if *device_index >= devices.len() {
            *device_index = 0;
        }
        let dev_opts: Vec<Value> = devices
            .iter()
            .enumerate()
            .map(|(i, d)| json!({"label": d.name, "value": i}))
            .collect();

        let (px_names, filtered_modes): (Vec<String>, Vec<CaptureMode>) = devices
            .get(*device_index)
            .map(|d| {
                let fmts = distinct_formats(&d.modes);
                if *pixel_format_index > fmts.len() {
                    *pixel_format_index = 0;
                }
                let active_filter = if *pixel_format_index == 0 {
                    None
                } else {
                    fmts.get(*pixel_format_index - 1).map(String::as_str)
                };
                let modes: Vec<CaptureMode> = filter_modes(&d.modes, active_filter)
                    .into_iter()
                    .cloned()
                    .collect();
                (fmts, modes)
            })
            .unwrap_or_default();

        let mut px_opts: Vec<Value> = vec![json!({"label": ALL_FORMATS_LABEL, "value": 0})];
        for (idx, name) in px_names.iter().enumerate() {
            px_opts.push(json!({"label": name, "value": idx + 1}));
        }
        let fmt_opts: Vec<Value> = filtered_modes
            .iter()
            .enumerate()
            .map(|(i, m)| json!({"label": m.label(), "value": i}))
            .collect();
        if *format_index >= fmt_opts.len() {
            *format_index = 0;
        }
        let footer = if devices.is_empty() {
            "未检测到视频采集卡或摄像头，请插入后点击刷新设备".to_owned()
        } else if !px_names.is_empty() {
            format!("已检测到采集设备（支持格式：{}），点击开启采集即可预览", px_names.join(" / "))
        } else {
            "已检测到采集设备，点击开启采集即可低延迟预览".to_owned()
        };
        emit_patch(
            out,
            json!({
                "deviceOptions": dev_opts,
                "pixelFormatOptions": px_opts,
                "formatOptions": fmt_opts,
                "deviceIndex": *device_index,
                "pixelFormatIndex": *pixel_format_index,
                "formatIndex": *format_index,
                "footerStatus": footer
            }),
        );
    };

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match msg["type"].as_str().unwrap_or("") {
            "init" => {
                frame_addr = msg["frameAddr"].as_str().unwrap_or("").to_owned();
                frame_token = msg["frameToken"].as_str().unwrap_or("").to_owned();
                data_dir = msg["dataDir"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from);
                match mf::list_devices() {
                    Ok(list) => {
                        devices = list;
                        push_devices(
                            &devices,
                            &mut device_index,
                            &mut pixel_format_index,
                            &mut format_index,
                            &out,
                        );
                        sync_device_color_profile(
                            &devices,
                            device_index,
                            data_dir.as_deref(),
                            &color_state,
                            &out,
                        );
                    }
                    Err(e) => {
                        emit(&out, json!({"type": "error", "message": e.to_string()}));
                    }
                }
            }
            "set_state" => {
                let key = msg["key"].as_str().unwrap_or("");
                match key {
                    "deviceIndex" => {
                        let preferred =
                            selected_format_name(&devices, device_index, pixel_format_index);
                        device_index = msg["value"].as_u64().unwrap_or(0) as usize;
                        pixel_format_index = resolve_pixel_format_index_for_device(
                            &devices,
                            device_index,
                            preferred.as_deref(),
                        );
                        format_index = 0;
                        push_devices(
                            &devices,
                            &mut device_index,
                            &mut pixel_format_index,
                            &mut format_index,
                            &out,
                        );
                        sync_device_color_profile(
                            &devices,
                            device_index,
                            data_dir.as_deref(),
                            &color_state,
                            &out,
                        );
                    }
                    "pixelFormatIndex" => {
                        pixel_format_index = msg["value"].as_u64().unwrap_or(0) as usize;
                        format_index = 0;
                        push_devices(
                            &devices,
                            &mut device_index,
                            &mut pixel_format_index,
                            &mut format_index,
                            &out,
                        );
                    }
                    "formatIndex" => {
                        format_index = msg["value"].as_u64().unwrap_or(0) as usize;
                    }
                    "autoCalibrateOnStart" => {
                        if let Some(enabled) = msg["value"].as_bool() {
                            let (cfg, patch) = color_state.update_config(|c| {
                                c.auto_calibrate_on_start = enabled;
                            });
                            if let Some(dev) = devices.get(device_index) {
                                save_color_profile(
                                    data_dir.as_deref(),
                                    &device_profile_key(dev),
                                    &cfg,
                                );
                            }
                            emit_patch(&out, patch);
                        }
                    }
                    "colorMode" | "preSat" | "preBright" | "brightness" | "contrast"
                    | "saturation" | "hue" | "tempShift" | "tintShift" => {
                        if let Some(val) = value_as_i64(&msg["value"]) {
                            let (cfg, patch) = color_state.update_config(|c| match key {
                                "colorMode" => c.color_mode = val,
                                "preSat" => c.pre_sat = val,
                                "preBright" => c.pre_bright = val,
                                "brightness" => c.brightness = val,
                                "contrast" => c.contrast = val,
                                "saturation" => c.saturation = val,
                                "hue" => c.hue = val,
                                "tempShift" => c.temp_shift = val,
                                "tintShift" => c.tint_shift = val,
                                _ => {}
                            });
                            if let Some(dev) = devices.get(device_index) {
                                save_color_profile(
                                    data_dir.as_deref(),
                                    &device_profile_key(dev),
                                    &cfg,
                                );
                            }
                            emit_patch(&out, patch);
                        }
                    }
                    _ => {}
                }
            }
            "action" => {
                let act = msg["action"].as_str().unwrap_or("");
                match act {
                    "refresh_devices" => {
                        if active_stop.is_none() {
                            let preferred =
                                selected_format_name(&devices, device_index, pixel_format_index);
                            match mf::list_devices() {
                                Ok(list) => {
                                    devices = list;
                                    if device_index >= devices.len() {
                                        device_index = 0;
                                    }
                                    pixel_format_index = resolve_pixel_format_index_for_device(
                                        &devices,
                                        device_index,
                                        preferred.as_deref(),
                                    );
                                    format_index = 0;
                                    push_devices(
                                        &devices,
                                        &mut device_index,
                                        &mut pixel_format_index,
                                        &mut format_index,
                                        &out,
                                    );
                                    sync_device_color_profile(
                                        &devices,
                                        device_index,
                                        data_dir.as_deref(),
                                        &color_state,
                                        &out,
                                    );
                                }
                                Err(e) => {
                                    emit(&out, json!({"type": "error", "message": e.to_string()}));
                                }
                            }
                        }
                    }
                    "toggle_capture" => {
                        if active_stop.is_some() {
                            stop_capture(&mut active_stop, &mut active_thread, &out);
                        } else if let Some(dev) = devices.get(device_index).cloned() {
                            let fmts = distinct_formats(&dev.modes);
                            let active_filter = if pixel_format_index == 0 {
                                None
                            } else {
                                fmts.get(pixel_format_index - 1).map(String::as_str)
                            };
                            let filtered = filter_modes(&dev.modes, active_filter);
                            let mode = filtered.get(format_index).copied().cloned();
                            let stop = Arc::new(AtomicBool::new(false));
                            let stop_c = stop.clone();
                            let out_c = out.clone();
                            let color_c = color_state.clone();
                            let dev_key = device_profile_key(&dev);
                            let data_dir_c = data_dir.clone();
                            let addr = frame_addr.clone();
                            let tok = frame_token.clone();
                            emit_patch(
                                &out,
                                json!({
                                    "active": true,
                                    "loading": true,
                                    "status": "正在开启采集…",
                                    "statusPhase": 1,
                                    "footerStatus": format!("正在打开 {} …", dev.name)
                                }),
                            );
                            let handle = thread::spawn(move || {
                                if let Err(err) = mf::run_capture(
                                    dev.symlink,
                                    dev_key,
                                    data_dir_c,
                                    mode,
                                    addr,
                                    tok,
                                    stop_c.clone(),
                                    color_c,
                                    out_c.clone(),
                                ) {
                                    if !stop_c.load(Ordering::Relaxed) {
                                        emit(
                                            &out_c,
                                            json!({"type": "error", "message": err.to_string()}),
                                        );
                                        emit_patch(
                                            &out_c,
                                            json!({
                                                "active": false,
                                                "loading": false,
                                                "status": "采集失败",
                                                "statusPhase": 3
                                            }),
                                        );
                                    }
                                }
                            });
                            active_stop = Some(stop);
                            active_thread = Some(handle);
                        } else {
                            emit(
                                &out,
                                json!({"type": "error", "message": "未检测到可用视频采集设备。"}),
                            );
                        }
                    }
                    "rotate_cw" => {
                        rotation = (rotation + 90) % 360;
                        emit_patch(
                            &out,
                            json!({
                                "rotation": rotation,
                                "transformText": transform_summary(rotation, flip_h, flip_v)
                            }),
                        );
                    }
                    "toggle_flip_h" => {
                        flip_h = !flip_h;
                        emit_patch(
                            &out,
                            json!({
                                "flipH": flip_h,
                                "transformText": transform_summary(rotation, flip_h, flip_v)
                            }),
                        );
                    }
                    "toggle_flip_v" => {
                        flip_v = !flip_v;
                        emit_patch(
                            &out,
                            json!({
                                "flipV": flip_v,
                                "transformText": transform_summary(rotation, flip_h, flip_v)
                            }),
                        );
                    }
                    "reset_transform" => {
                        rotation = 0;
                        flip_h = false;
                        flip_v = false;
                        emit_patch(
                            &out,
                            json!({
                                "fitMode": 0,
                                "rotation": 0,
                                "flipH": false,
                                "flipV": false,
                                "transformText": "0°"
                            }),
                        );
                    }
                    "auto_calibrate_color" => {
                        if active_stop.is_some() {
                            color_state
                                .manual_calibrate_req
                                .store(true, Ordering::Release);
                        } else {
                            emit(
                                &out,
                                json!({"type": "notify", "message": "请先开启采集，再点击一键自动校对"}),
                            );
                        }
                    }
                    "reset_color" => {
                        let keep_auto_start = color_state.auto_calibrate_on_start();
                        let cfg = ColorConfig::passthrough_with_auto_start(keep_auto_start);
                        let patch = color_state.set_config(cfg.clone());
                        if let Some(dev) = devices.get(device_index) {
                            save_color_profile(
                                data_dir.as_deref(),
                                &device_profile_key(dev),
                                &cfg,
                            );
                        }
                        emit_patch(&out, patch);
                        emit(&out, json!({"type": "notify", "message": "已重置色彩为原始直通"}));
                    }
                    _ => {}
                }
            }
            "shutdown" => {
                stop_capture(&mut active_stop, &mut active_thread, &out);
                break;
            }
            _ => {}
        }
    }
    stop_capture(&mut active_stop, &mut active_thread, &out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_conversion_handles_top_down_and_bottom_up_strides() {
        let src = vec![
            10, 20, 30, 0, 40, 50, 60, 0, // row 0
            70, 80, 90, 0, 100, 110, 120, 0, // row 1
        ];
        let mut dst = Vec::new();
        bgra_to_rgba_into(&src, 2, 2, 8, &mut dst);
        assert_eq!(
            dst,
            vec![30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 120, 110, 100, 255]
        );
        bgra_to_rgba_into(&src, 2, 2, -8, &mut dst);
        assert_eq!(
            dst,
            vec![90, 80, 70, 255, 120, 110, 100, 255, 30, 20, 10, 255, 60, 50, 40, 255]
        );
    }

    #[test]
    fn fourcc_and_rgb_subtypes_decode_cleanly() {
        let tail = [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71];
        assert_eq!(
            subtype_label_from_parts(u32::from_le_bytes(*b"YUY2"), 0, 0x10, tail),
            "YUY2"
        );
        assert_eq!(
            subtype_label_from_parts(u32::from_le_bytes(*b"NV12"), 0, 0x10, tail),
            "NV12"
        );
        assert_eq!(
            subtype_label_from_parts(u32::from_le_bytes(*b"MJPG"), 0, 0x10, tail),
            "MJPEG"
        );
        assert_eq!(
            subtype_label_from_parts(u32::from_le_bytes(*b"IYUV"), 0, 0x10, tail),
            "I420"
        );
        assert_eq!(subtype_label_from_parts(20, 0, 0x10, tail), "RGB24");
        assert_eq!(subtype_label_from_parts(22, 0, 0x10, tail), "RGB32");
    }

    #[test]
    fn pixel_converters_output_expected_dimensions_and_neutral_gray() {
        let mut dst = Vec::new();
        // Neutral mid-gray: Y=128, U=128, V=128
        let yuy2 = vec![128, 128, 128, 128, 128, 128, 128, 128];
        yuy2_to_rgba_into(&yuy2, 2, 2, 4, &mut dst);
        assert_eq!(dst.len(), 16);
        assert!((dst[0] as i32 - 130).abs() <= 3 && dst[3] == 255);

        let uyvy = vec![128, 128, 128, 128, 128, 128, 128, 128];
        uyvy_to_rgba_into(&uyvy, 2, 2, 4, &mut dst);
        assert_eq!(dst.len(), 16);
        assert!((dst[0] as i32 - 130).abs() <= 3 && dst[3] == 255);

        let nv12 = vec![128, 128, 128, 128, 128, 128];
        nv12_to_rgba_into(&nv12, 2, 2, 2, &mut dst);
        assert_eq!(dst.len(), 16);
        assert!((dst[0] as i32 - 130).abs() <= 3 && dst[3] == 255);

        let i420 = vec![128, 128, 128, 128, 128, 128];
        i420_to_rgba_into(&i420, 2, 2, 2, &mut dst);
        assert_eq!(dst.len(), 16);
        assert!((dst[0] as i32 - 130).abs() <= 3 && dst[3] == 255);

        let bgr24 = vec![10, 20, 30, 40, 50, 60];
        bgr24_to_rgba_into(&bgr24, 2, 1, 6, &mut dst);
        assert_eq!(dst, vec![30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn distinct_formats_preserves_and_filters_all_formats() {
        let modes = vec![
            CaptureMode {
                width: 1920,
                height: 1080,
                fps_num: 60,
                fps_den: 1,
                format_name: "MJPEG".into(),
                native_index: 0,
            },
            CaptureMode {
                width: 1920,
                height: 1080,
                fps_num: 60,
                fps_den: 1,
                format_name: "YUY2".into(),
                native_index: 1,
            },
            CaptureMode {
                width: 1920,
                height: 1080,
                fps_num: 60,
                fps_den: 1,
                format_name: "NV12".into(),
                native_index: 2,
            },
        ];
        assert_eq!(distinct_formats(&modes), vec!["NV12", "YUY2", "MJPEG"]);
        assert_eq!(filter_modes(&modes, None).len(), 3);
        assert_eq!(filter_modes(&modes, Some("YUY2")).len(), 1);
    }

    #[test]
    fn device_switch_preserves_supported_format_name_and_falls_back_otherwise() {
        let mode = |fmt: &str, idx: u32| CaptureMode {
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            format_name: fmt.into(),
            native_index: idx,
        };
        let devices = vec![
            CaptureDevice {
                name: "Card A".into(),
                symlink: "a".into(),
                modes: vec![mode("NV12", 0), mode("RGB24", 1), mode("MJPEG", 2)],
            },
            CaptureDevice {
                name: "Cam B".into(),
                symlink: "b".into(),
                modes: vec![mode("YUY2", 0), mode("MJPEG", 1)],
            },
        ];
        // Card A distinct_formats: ["NV12", "RGB24", "MJPEG"] (1=NV12, 2=RGB24, 3=MJPEG)
        // Cam B distinct_formats: ["YUY2", "MJPEG"] (1=YUY2, 2=MJPEG)
        let pref_mjpeg = selected_format_name(&devices, 0, 3);
        assert_eq!(pref_mjpeg.as_deref(), Some("MJPEG"));
        assert_eq!(
            resolve_pixel_format_index_for_device(&devices, 1, pref_mjpeg.as_deref()),
            2
        );

        let pref_rgb24 = selected_format_name(&devices, 0, 2);
        assert_eq!(pref_rgb24.as_deref(), Some("RGB24"));
        assert_eq!(
            resolve_pixel_format_index_for_device(&devices, 1, pref_rgb24.as_deref()),
            0
        );

        assert_eq!(selected_format_name(&devices, 0, 0), None);
        assert_eq!(resolve_pixel_format_index_for_device(&devices, 1, None), 0);
    }

    #[test]
    fn color_matrix_identity_is_noop() {
        let cfg = ColorConfig::passthrough();
        let mat = FixedColorMatrix::from_config(&cfg, ResolvedColorMode::Passthrough);
        assert!(mat.identity);
        let mut rgba = vec![12, 34, 56, 255, 200, 150, 100, 255];
        let orig = rgba.clone();
        mat.apply_rgba_in_place(&mut rgba);
        assert_eq!(rgba, orig);
    }

    #[test]
    fn ycbcr_709_alignment_recovers_true_rgb_and_undoes_card_procamp() {
        let cfg = ColorConfig {
            color_mode: COLOR_MODE_YCBCR_709_LIM,
            pre_sat: 135,
            pre_bright: 12,
            ..ColorConfig::default()
        };
        let mat = FixedColorMatrix::from_config(&cfg, ResolvedColorMode::YCbCr709Limited);
        assert!(!mat.identity);

        // Real MS2109 + controller YCbCr samples:
        // topbar black=(161,37,151), white trash=(125,250,128), VSCode blue=(30,133,208)
        let mut rgba = vec![
            161, 37, 151, 255,
            125, 250, 128, 255,
            30, 133, 208, 255,
        ];
        mat.apply_rgba_in_place(&mut rgba);

        // Dark topbar recovered to neutral dark gray (~20..40), no purple tint
        assert!(rgba[0] <= 42 && rgba[1] <= 42 && rgba[2] <= 42, "topbar={:?}", &rgba[0..4]);
        assert!((rgba[0] as i32 - rgba[1] as i32).abs() <= 18);
        assert!((rgba[2] as i32 - rgba[1] as i32).abs() <= 18);
        // White highlight recovered to near-neutral bright white (>230)
        assert!(rgba[4] >= 230 && rgba[5] >= 230 && rgba[6] >= 230, "white={:?}", &rgba[4..8]);
        assert!((rgba[4] as i32 - rgba[5] as i32).abs() <= 15);
        // VS Code blue recovered with strong B > G > R
        assert!(rgba[8] <= 20 && rgba[9] >= 130 && rgba[10] >= 190, "blue={:?}", &rgba[8..12]);
        assert_eq!(rgba[3], 255);
        assert_eq!(rgba[7], 255);
        assert_eq!(rgba[11], 255);
    }

    #[test]
    fn auto_align_detects_corrupted_ycbcr_and_preserves_normal_rgb() {
        // Construct a 64x64 synthetic frame matching MS2109+YCbCr distribution:
        // 30% dark topbar (161,37,151), 40% mid sky/foliage (110,160,145), 30% bright neutral (122,240,124)
        let (w, h) = (64usize, 64usize);
        let mut bad = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let (r, g, b) = if y < 20 {
                    (161, 38, 151)
                } else if y < 44 {
                    (112, 165, 146)
                } else {
                    (122, 240, 124)
                };
                bad[i] = r;
                bad[i + 1] = g;
                bad[i + 2] = b;
                bad[i + 3] = 255;
            }
        }
        let res = analyze_raw_frame(&bad, w, h, false);
        assert!(res.has_content);
        assert_eq!(res.mode, ResolvedColorMode::YCbCr709Limited);
        assert!((120..=145).contains(&res.pre_sat), "pre_sat={}", res.pre_sat);
        assert!((8..=20).contains(&res.pre_bright), "pre_bright={}", res.pre_bright);

        // Apply recovered transform -> re-running auto_align must now detect normal Passthrough!
        let mut fixed = bad.clone();
        let cfg = ColorConfig {
            color_mode: COLOR_MODE_YCBCR_709_LIM,
            pre_sat: res.pre_sat,
            pre_bright: res.pre_bright,
            ..ColorConfig::default()
        };
        FixedColorMatrix::from_config(&cfg, res.mode).apply_rgba_in_place(&mut fixed);
        let res_fixed = analyze_raw_frame(&fixed, w, h, false);
        assert!(res_fixed.has_content);
        assert_eq!(res_fixed.mode, ResolvedColorMode::Passthrough);
    }

    #[test]
    fn auto_align_detects_pure_ycbcr_and_limited_range() {
        let (w, h) = (48usize, 48usize);
        // Pure YCbCr-as-RGB (Cr=128, Y=16..235, Cb=128) with zero procamp bias
        let mut pure_ycc = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let y_val = (16 + (y * 219) / (h - 1)) as u8;
                pure_ycc[i] = 128;
                pure_ycc[i + 1] = y_val;
                pure_ycc[i + 2] = 128;
                pure_ycc[i + 3] = 255;
            }
        }
        let res = analyze_raw_frame(&pure_ycc, w, h, false);
        assert_eq!(res.mode, ResolvedColorMode::YCbCr709Limited);
        assert_eq!(res.pre_sat, 100);
        assert_eq!(res.pre_bright, 0);

        // Hard-clamped 16..235 normal grayscale RGB -> detected only when detect_limited_range=true
        let mut lim = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let v = (16 + (y * 219) / (h - 1)) as u8;
                lim[i] = v;
                lim[i + 1] = v;
                lim[i + 2] = v;
                lim[i + 3] = 255;
            }
        }
        assert_eq!(analyze_raw_frame(&lim, w, h, false).mode, ResolvedColorMode::Passthrough);
        assert_eq!(analyze_raw_frame(&lim, w, h, true).mode, ResolvedColorMode::ExpandLimited);
    }

    #[test]
    fn swap_rb_swap_uv_and_expand_limited_behave_accurately() {
        let mut px = vec![10, 80, 220, 255];
        FixedColorMatrix::from_config(&ColorConfig::default(), ResolvedColorMode::SwapRb)
            .apply_rgba_in_place(&mut px);
        assert_eq!(px, vec![220, 80, 10, 255]);

        let mut gray = vec![128, 128, 128, 255];
        FixedColorMatrix::from_config(&ColorConfig::default(), ResolvedColorMode::SwapUv)
            .apply_rgba_in_place(&mut gray);
        assert!((gray[0] as i32 - 128).abs() <= 1 && (gray[1] as i32 - 128).abs() <= 1 && (gray[2] as i32 - 128).abs() <= 1);

        let mut lim = vec![16, 16, 16, 255, 235, 235, 235, 255];
        FixedColorMatrix::from_config(&ColorConfig::default(), ResolvedColorMode::ExpandLimited)
            .apply_rgba_in_place(&mut lim);
        assert_eq!(lim, vec![0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn color_profile_roundtrip_persists_per_device() {
        let tmp_dir = std::env::temp_dir().join(format!("pc-capture-color-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let cfg = ColorConfig {
            color_mode: COLOR_MODE_YCBCR_709_LIM,
            auto_calibrate_on_start: false,
            pre_sat: 135,
            pre_bright: 12,
            brightness: 4,
            contrast: 105,
            saturation: 110,
            hue: -5,
            temp_shift: 6,
            tint_shift: -2,
        };
        save_color_profile(Some(&tmp_dir), "usb-ms2109", &cfg);
        let loaded = load_color_profiles(Some(&tmp_dir));
        assert_eq!(loaded.get("usb-ms2109"), Some(&cfg));
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn startup_auto_calibration_runs_even_from_saved_passthrough_and_can_be_disabled() {
        let state = ColorSharedState::new(ColorConfig::passthrough_with_auto_start(true));
        let _ = state.prepare_for_new_capture();
        let (_, _, _, start_pending) = state.snapshot_matrix();
        assert!(start_pending);

        let detected = AutoAlignResult {
            has_content: true,
            mode: ResolvedColorMode::YCbCr709Limited,
            pre_sat: 135,
            pre_bright: 12,
        };
        let (cfg, mat, patch, msg) = state.apply_auto_result(detected, false, true);
        assert_eq!(cfg.color_mode, COLOR_MODE_YCBCR_709_LIM);
        assert_eq!(cfg.pre_sat, 135);
        assert_eq!(cfg.pre_bright, 12);
        assert!(cfg.auto_calibrate_on_start);
        assert!(!mat.identity);
        assert_eq!(patch["colorText"], "YCbCr 709");
        assert!(msg.contains("开启采集已自动校对"));
        assert!(!state.snapshot_matrix().3);

        // When disabled, prepare_for_new_capture does not schedule startup calibration
        let disabled = ColorSharedState::new(ColorConfig::passthrough_with_auto_start(false));
        let _ = disabled.prepare_for_new_capture();
        assert!(!disabled.snapshot_matrix().3);
    }
}
