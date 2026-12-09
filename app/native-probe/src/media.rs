//! Windows Media Foundation feasibility probe; uses system codecs.
use anyhow::{ensure, Result};
use std::path::Path;
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Foundation::HMODULE,
        Graphics::{Direct3D::*, Direct3D11::*},
        Media::MediaFoundation::*,
        System::Com::*,
    },
};

pub(crate) struct Environment;
impl Environment {
    pub(crate) fn new() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(error.into());
            }
        }
        Ok(Self)
    }
}
impl Drop for Environment {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}
pub(crate) fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_100ns: i64,
    pub duration_100ns: Option<i64>,
    pub rgba: Vec<u8>,
}
struct HardwareVideoDevice {
    _device: ID3D11Device,
    manager: IMFDXGIDeviceManager,
}
impl HardwareVideoDevice {
    fn new() -> Result<Self> {
        unsafe {
            let levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let device =
                device.ok_or_else(|| anyhow::anyhow!("D3D11CreateDevice returned no device"))?;
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let mut reset_token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)?;
            let manager = manager
                .ok_or_else(|| anyhow::anyhow!("MFCreateDXGIDeviceManager returned no manager"))?;
            manager.ResetDevice(&device, reset_token)?;
            Ok(Self {
                _device: device,
                manager,
            })
        }
    }
}
pub struct Reader {
    reader: IMFSourceReader,
    format: Format,
    _d3d: Option<HardwareVideoDevice>,
    _environment: Environment,
}
struct Format {
    width: u32,
    height: u32,
    coded_height: u32,
    stride: i32,
    x: u32,
    y: u32,
}
unsafe fn dimensions(reader: &IMFSourceReader) -> Result<Format> {
    let actual = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?;
    ensure!(
        actual.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_RGB32,
        "Source reader changed away from RGB32"
    );
    let size = actual.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (width, height) = ((size >> 32) as u32, size as u32);
    ensure!(
        width > 0 && height > 0 && u64::from(width) * u64::from(height) * 4 <= 128 * 1024 * 1024,
        "Video dimensions exceed probe budget"
    );
    let stride = actual
        .GetUINT32(&MF_MT_DEFAULT_STRIDE)
        .map(|n| n as i32)
        .unwrap_or((width * 4) as i32);
    let mut format = Format {
        width,
        height,
        coded_height: height,
        stride,
        x: 0,
        y: 0,
    };
    for key in [MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_GEOMETRIC_APERTURE] {
        if let Ok(size) = actual.GetBlobSize(&key) {
            ensure!(
                size as usize == std::mem::size_of::<MFVideoArea>(),
                "Invalid video display aperture"
            );
            let mut bytes = vec![0u8; size as usize];
            actual.GetBlob(&key, &mut bytes, None)?;
            let area = std::ptr::read_unaligned(bytes.as_ptr() as *const MFVideoArea);
            ensure!(
                area.OffsetX.value >= 0
                    && area.OffsetY.value >= 0
                    && area.OffsetX.fract == 0
                    && area.OffsetY.fract == 0
                    && area.Area.cx > 0
                    && area.Area.cy > 0,
                "Unsupported video display aperture"
            );
            let (x, y, w, h) = (
                area.OffsetX.value as u32,
                area.OffsetY.value as u32,
                area.Area.cx as u32,
                area.Area.cy as u32,
            );
            ensure!(
                x + w <= width && y + h <= height,
                "Video aperture outside decoded frame"
            );
            format.x = x;
            format.y = y;
            format.width = w;
            format.height = h;
            break;
        }
    }
    Ok(format)
}
pub(crate) struct VideoSample {
    sample: IMFSample,
    pub timestamp_100ns: i64,
    pub duration_100ns: Option<i64>,
}

fn downsample_step(width: u32, height: u32, max_edge: u32) -> u32 {
    let mut step = 1;
    while width.max(height).div_ceil(step) > max_edge.max(1) {
        step *= 2;
    }
    step
}

fn rgba_word(bgra: u32) -> u32 {
    ((bgra & 0x00ff_0000) >> 16) | (bgra & 0x0000_ff00)
        | ((bgra & 0x0000_00ff) << 16) | 0xff00_0000
}

#[inline]
fn bgra_to_rgba_scalar(src: &[u8], dst: &mut [u8]) {
    for (from, to) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let pixel = rgba_word(u32::from_le_bytes(from.try_into().unwrap()));
        to.copy_from_slice(&pixel.to_le_bytes());
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn bgra_to_rgba_ssse3(src: &[u8], dst: &mut [u8]) {
    use std::arch::x86_64::*;
    let len = src.len().min(dst.len()) & !3;
    let shuffle = _mm_setr_epi8(2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);
    let alpha = _mm_set1_epi32(0xFF00_0000u32 as i32);
    let sp = src.as_ptr();
    let dp = dst.as_mut_ptr();
    let mut i = 0;
    while i + 16 <= len {
        let v = _mm_loadu_si128(sp.add(i) as *const __m128i);
        let rgba = _mm_or_si128(_mm_shuffle_epi8(v, shuffle), alpha);
        _mm_storeu_si128(dp.add(i) as *mut __m128i, rgba);
        i += 16;
    }
    if i < len {
        bgra_to_rgba_scalar(&src[i..len], &mut dst[i..len]);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn bgra_to_rgba_avx2(src: &[u8], dst: &mut [u8]) {
    use std::arch::x86_64::*;
    let len = src.len().min(dst.len()) & !3;
    let shuffle = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15,
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15,
    );
    let alpha = _mm256_set1_epi32(0xFF00_0000u32 as i32);
    let sp = src.as_ptr();
    let dp = dst.as_mut_ptr();
    let mut i = 0;
    while i + 32 <= len {
        let v = _mm256_loadu_si256(sp.add(i) as *const __m256i);
        let rgba = _mm256_or_si256(_mm256_shuffle_epi8(v, shuffle), alpha);
        _mm256_storeu_si256(dp.add(i) as *mut __m256i, rgba);
        i += 32;
    }
    if i + 16 <= len {
        bgra_to_rgba_ssse3(&src[i..len], &mut dst[i..len]);
    } else if i < len {
        bgra_to_rgba_scalar(&src[i..len], &mut dst[i..len]);
    }
}

fn select_bgra_to_rgba_row() -> fn(&[u8], &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            return |src, dst| unsafe { bgra_to_rgba_avx2(src, dst) };
        }
        if std::arch::is_x86_feature_detected!("ssse3") {
            return |src, dst| unsafe { bgra_to_rgba_ssse3(src, dst) };
        }
    }
    bgra_to_rgba_scalar
}

// Independent channel accumulation for a 2×2 box, without cross-channel carries.
fn average_bgra(samples: [u32; 4]) -> u32 {
    let rb: u32 = samples.iter().map(|pixel| pixel & 0x00ff_00ff).sum();
    let g: u32 = samples.iter().map(|pixel| pixel & 0x0000_ff00).sum();
    ((rb >> 2) & 0x00ff_00ff) | ((g >> 2) & 0x0000_ff00)
}

fn decoded_row<'a>(bytes: &'a [u8], format: &Format, stride: usize, visible_row: usize) -> &'a [u8] {
    let line = visible_row + format.y as usize;
    let source_row = if format.stride < 0 { format.coded_height as usize - 1 - line } else { line };
    let start = source_row * stride + format.x as usize * 4;
    &bytes[start..start + format.width as usize * 4]
}

fn convert_rows<'a>(
    dest: &mut [u8],
    width: u32,
    step: usize,
    f: &Format,
    row_at: impl Fn(usize) -> &'a [u8],
) {
    let convert_row = select_bgra_to_rgba_row();
    for (row, to) in dest.chunks_exact_mut(width as usize * 4).enumerate() {
        let top = row_at(row * step);
        if step == 1 {
            convert_row(top, to);
        } else {
            let bottom = row_at((row * step + step - 1).min(f.height as usize - 1));
            let word = |line: &[u8], col: usize| {
                u32::from_le_bytes(line[col * 4..col * 4 + 4].try_into().unwrap())
            };
            for (col, to) in to.chunks_exact_mut(4).enumerate() {
                let x = col * step;
                let x2 = (x + step - 1).min(f.width as usize - 1);
                let pixel = average_bgra([
                    word(top, x),
                    word(top, x2),
                    word(bottom, x),
                    word(bottom, x2),
                ]);
                to.copy_from_slice(&rgba_word(pixel).to_le_bytes());
            }
        }
    }
}

impl Reader {
    pub fn has_audio(&self) -> bool {
        unsafe {
            self.reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
                .is_ok()
        }
    }
    pub fn rewind(&self) -> Result<()> {
        unsafe {
            self.reader
                .SetCurrentPosition(&windows::core::GUID::zeroed(), &0i64.into())?;
        }
        Ok(())
    }
    pub fn open(path: &Path) -> Result<Self> {
        let environment = Environment::new()?;
        let path = wide(path);
        let (reader, format, d3d) = Self::open_source(&path, true, None)
            .or_else(|_| Self::open_source(&path, false, None))?;
        Ok(Self {
            reader,
            format,
            _d3d: d3d,
            _environment: environment,
        })
    }

    pub(crate) fn open_wallpaper(path: &Path, max_edge: u32) -> Result<Self> {
        let environment = Environment::new()?;
        let path = wide(path);
        let (reader, format, d3d) = Self::open_source(&path, true, Some(max_edge))
            .or_else(|_| Self::open_source(&path, false, Some(max_edge)))?;
        Ok(Self {
            reader,
            format,
            _d3d: d3d,
            _environment: environment,
        })
    }

    fn open_source(
        path: &[u16],
        hardware: bool,
        max_edge: Option<u32>,
    ) -> Result<(IMFSourceReader, Format, Option<HardwareVideoDevice>)> {
        unsafe {
            let d3d = if hardware {
                Some(HardwareVideoDevice::new()?)
            } else {
                None
            };
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, if hardware { 4 } else { 2 })?;
            let attributes = attributes.unwrap();
            let processing = if max_edge.is_some() {
                &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING
            } else {
                &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING
            };
            attributes.SetUINT32(processing, 1)?;
            if let Some(hw) = &d3d {
                attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
                attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &hw.manager)?;
            }
            let reader = MFCreateSourceReaderFromURL(PCWSTR(path.as_ptr()), &attributes)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)?;
            let media_type = MFCreateMediaType()?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            if let Some(max_edge) = max_edge {
                let input = reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)?;
                let frame_size = input.GetUINT64(&MF_MT_FRAME_SIZE)?;
                let (width, height) = ((frame_size >> 32) as u32, frame_size as u32);
                ensure!(width > 0 && height > 0, "Invalid native video dimensions");
                let step = downsample_step(width, height, max_edge);
                if step != 1 {
                    let size = (u64::from(width.div_ceil(step)) << 32) | u64::from(height.div_ceil(step));
                    media_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
                }
            }
            reader.SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &media_type,
            )?;
            let format = dimensions(&reader)?;
            ensure!(
                max_edge.is_none_or(|limit| format.width.max(format.height) <= limit),
                "Media Foundation could not limit wallpaper output dimensions"
            );
            Ok((reader, format, d3d))
        }
    }

    /// Read timing and the sample handle; dropping it skips buffer conversion and locking.
    pub(crate) fn read_sample(&mut self) -> Result<Option<VideoSample>> {
        unsafe {
            loop {
                let mut flags = 0;
                let mut timestamp = 0;
                let mut sample = None;
                self.reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0, None,
                    Some(&mut flags), Some(&mut timestamp), Some(&mut sample),
                )?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    self.format = dimensions(&self.reader)?;
                }
                if let Some(sample) = sample {
                    return Ok(Some(VideoSample {
                        timestamp_100ns: timestamp,
                        duration_100ns: sample.GetSampleDuration().ok().filter(|&n| n > 0),
                        sample,
                    }));
                }
            }
        }
    }

    fn output_layout(&self, max_edge: u32) -> (u32, u32, usize) {
        let f = &self.format;
        let step = downsample_step(f.width, f.height, max_edge);
        (f.width.div_ceil(step), f.height.div_ceil(step), step as usize)
    }

    pub(crate) fn decode_sample<T>(
        &self,
        sample: &VideoSample,
        max_edge: u32,
        allocate: impl FnOnce(u32, u32) -> T,
        pixels: impl FnOnce(&mut T) -> &mut [u8],
    ) -> Result<T> {
        let (width, height, step) = self.output_layout(max_edge);
        let f = &self.format;
        let stride = f.stride.unsigned_abs() as usize;
        let mut output = allocate(width, height);
        unsafe {
            let buffer = if sample.sample.GetBufferCount()? == 1 {
                sample.sample.GetBufferByIndex(0)?
            } else {
                sample.sample.ConvertToContiguousBuffer()?
            };
            if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
                let mut scanline0 = std::ptr::null_mut();
                let mut pitch = 0i32;
                if buf2d.Lock2D(&mut scanline0, &mut pitch).is_ok() {
                    let result = (|| {
                        let abs_pitch = pitch.unsigned_abs() as usize;
                        ensure!(
                            abs_pitch >= (f.x + f.width) as usize * 4 && !scanline0.is_null(),
                            "Decoded 2D video buffer is incomplete"
                        );
                        let dest = pixels(&mut output);
                        convert_rows(dest, width, step, f, |visible_row| {
                            let line = (visible_row + f.y as usize) as isize;
                            let ptr = scanline0
                                .offset(line * pitch as isize)
                                .add(f.x as usize * 4);
                            std::slice::from_raw_parts(ptr, f.width as usize * 4)
                        });
                        Ok(())
                    })();
                    let _ = buf2d.Unlock2D();
                    return result.map(|()| output);
                }
            }
            let mut pointer = std::ptr::null_mut();
            let mut length = 0;
            buffer.Lock(&mut pointer, None, Some(&mut length))?;
            let result = (|| {
                ensure!(
                    stride >= (f.x + f.width) as usize * 4
                        && length as usize >= stride * f.coded_height as usize
                        && !pointer.is_null(),
                    "Decoded video buffer is incomplete"
                );
                let source = std::slice::from_raw_parts(pointer, length as usize);
                let dest = pixels(&mut output);
                convert_rows(dest, width, step, f, |visible_row| {
                    decoded_row(source, f, stride, visible_row)
                });
                Ok(())
            })();
            buffer.Unlock()?;
            result.map(|()| output)
        }
    }

    pub(crate) fn convert(&self, sample: VideoSample, max_edge: u32) -> Result<VideoFrame> {
        self.decode_sample(
            &sample,
            max_edge,
            |width, height| VideoFrame {
                width, height,
                timestamp_100ns: sample.timestamp_100ns,
                duration_100ns: sample.duration_100ns,
                rgba: vec![0; width as usize * height as usize * 4],
            },
            |frame| frame.rgba.as_mut_slice(),
        )
    }

    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        self.read_sample()?.map(|sample| self.convert(sample, u32::MAX)).transpose()
    }
}

/// Generate non-private moving pixels using the Windows H.264 encoder, not a downloaded fixture.
pub fn write_fixture(path: &Path) -> Result<()> {
    write_fixture_inner(path, false)
}
pub fn write_av_fixture(path: &Path) -> Result<()> {
    write_fixture_inner(path, true)
}
fn write_fixture_inner(path: &Path, audio: bool) -> Result<()> {
    ensure!(!path.exists(), "Fixture output already exists");
    let _environment = Environment::new()?;
    unsafe {
        let path = wide(path);
        let writer = MFCreateSinkWriterFromURL(PCWSTR(path.as_ptr()), None, None)?;
        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, 800_000)?;
        output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        output.SetUINT64(&MF_MT_FRAME_SIZE, (320u64 << 32) | 180)?;
        output.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)?;
        output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        let stream = writer.AddStream(&output)?;
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, (320u64 << 32) | 180)?;
        input.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        writer.SetInputMediaType(stream, &input, None)?;
        let audio_stream = if audio {
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
            output.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
            let index = writer.AddStream(&output)?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192_000)?;
            writer.SetInputMediaType(index, &input, None)?;
            Some(index)
        } else {
            None
        };
        writer.BeginWriting()?;
        for frame in 0..60 {
            let buffer = MFCreateMemoryBuffer(320 * 180 * 4)?;
            let mut pointer = std::ptr::null_mut();
            buffer.Lock(&mut pointer, None, None)?;
            let bytes = std::slice::from_raw_parts_mut(pointer, 320 * 180 * 4);
            for (index, pixel) in bytes.chunks_exact_mut(4).enumerate() {
                let x = index % 320;
                let red = frame < 30;
                let moving = (x as i32 - frame * 4).abs() < 12;
                pixel.copy_from_slice(&[
                    if red { 20 } else { 210 },
                    if moving { 220 } else { 40 },
                    if red { 210 } else { 20 },
                    255,
                ]);
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(320 * 180 * 4)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i64::from(frame) * 10_000_000 / 30)?;
            sample.SetSampleDuration(10_000_000 / 30)?;
            writer.WriteSample(stream, &sample)?;
            if let Some(index) = audio_stream {
                let buffer = MFCreateMemoryBuffer(1600 * 4)?;
                let mut pointer = std::ptr::null_mut();
                buffer.Lock(&mut pointer, None, None)?;
                let bytes = std::slice::from_raw_parts_mut(pointer, 1600 * 4);
                for (i, pixel) in bytes.chunks_exact_mut(4).enumerate() {
                    let value =
                        ((f64::from(frame * 1600 + i as i32) * 440. * std::f64::consts::TAU
                            / 48_000.)
                            .sin()
                            * 512.) as i16;
                    pixel[..2].copy_from_slice(&value.to_le_bytes());
                    pixel[2..].copy_from_slice(&value.to_le_bytes());
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(1600 * 4)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(i64::from(frame) * 10_000_000 / 30)?;
                sample.SetSampleDuration(10_000_000 / 30)?;
                writer.WriteSample(index, &sample)?;
            }
        }
        writer.Finalize()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_h264_encode_decode_and_eof_release() -> Result<()> {
        let directory = std::path::PathBuf::from(
            std::env::var_os("WCS_TEST_ROOT").expect("isolated WCS_TEST_ROOT"),
        )
        .join(format!("media-{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let path = directory.join("synthetic.mp4");
        write_fixture(&path)?;
        let mut frames = Vec::new();
        {
            let mut reader = Reader::open(&path)?;
            while let Some(frame) = reader.next_frame()? {
                assert_eq!((frame.width, frame.height), (320, 180));
                frames.push((frame.timestamp_100ns, frame.rgba[0], frame.rgba[2]));
            }
        }
        assert_eq!(frames.len(), 60);
        assert!(frames.windows(2).all(|p| p[0].0 < p[1].0));
        assert!(frames[0].1 > 180 && frames[0].2 < 60);
        assert!(frames[59].2 > 180 && frames[59].1 < 60);
        {
            let mut reader = Reader::open(&path)?;
            let first = reader.read_sample()?.expect("first frame");
            let first_pts = first.timestamp_100ns;
            let converted = reader.convert(first, 180)?;
            assert_eq!((converted.width, converted.height), (160, 90));
            assert_eq!(converted.rgba.len(), 160 * 90 * 4);
            assert_eq!(converted.rgba[3], 255);
            drop(reader.read_sample()?.expect("skipped frame"));
            assert!(reader.read_sample()?.expect("third frame").timestamp_100ns > first_pts);
        }
        std::fs::remove_file(path)?;
        std::fs::remove_dir(directory)?;
        Ok(())
    }

    #[test]
    fn bgra_to_rgba_simd_matches_scalar_all_widths_and_alignments() {
        let convert = select_bgra_to_rgba_row();
        for &pixels in &[0usize, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 1512] {
            let bytes = pixels * 4;
            for offset in [0usize, 1, 3] {
                let mut src_buf = vec![0u8; bytes + offset];
                for (i, b) in src_buf[offset..].iter_mut().enumerate() {
                    *b = ((i.wrapping_mul(37).wrapping_add(13)) & 0xff) as u8;
                }
                let src = &src_buf[offset..];
                let mut expected = vec![0xAAu8; bytes];
                bgra_to_rgba_scalar(src, &mut expected);

                let mut actual_buf = vec![0x55u8; bytes + offset];
                convert(src, &mut actual_buf[offset..]);
                assert_eq!(&actual_buf[offset..], expected.as_slice(), "pixels={pixels} offset={offset}");

                #[cfg(target_arch = "x86_64")]
                {
                    if std::arch::is_x86_feature_detected!("ssse3") {
                        let mut ssse3_buf = vec![0x33u8; bytes + offset];
                        unsafe { bgra_to_rgba_ssse3(src, &mut ssse3_buf[offset..]) };
                        assert_eq!(&ssse3_buf[offset..], expected.as_slice(), "ssse3 pixels={pixels} offset={offset}");
                    }
                    if std::arch::is_x86_feature_detected!("avx2") {
                        let mut avx2_buf = vec![0x77u8; bytes + offset];
                        unsafe { bgra_to_rgba_avx2(src, &mut avx2_buf[offset..]) };
                        assert_eq!(&avx2_buf[offset..], expected.as_slice(), "avx2 pixels={pixels} offset={offset}");
                    }
                }
            }
        }
    }
}
