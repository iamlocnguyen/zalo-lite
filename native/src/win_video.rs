//! Pure Rust Windows Media Foundation (`mfplat.dll` + `mfreadwrite.dll`) COM FFI decoder
//! for in-app MP4/H.264 video playback without WebView2 or external `ffmpeg` binaries.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
const MF_VERSION: u32 = 0x0002_0070;
const MFSTARTUP_NOSOCKET: u32 = 0x1;
const MF_SOURCE_READER_FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
const MF_SOURCE_READER_MEDIASOURCE: u32 = 0xFFFF_FFFF;
const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x0000_0002;
const MAX_VIDEO_OUT_DIM: usize = 800;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// GUID_NULL = {00000000-0000-0000-0000-000000000000}
const GUID_NULL: Guid = Guid {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0; 8],
};

// MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING = {FB394F3D-CCF1-42EE-BBB3-F9B845D5681D}
const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: Guid = Guid {
    data1: 0xFB39_4F3D,
    data2: 0xCCF1,
    data3: 0x42EE,
    data4: [0xBB, 0xB3, 0xF9, 0xB8, 0x45, 0xD5, 0x68, 0x1D],
};

// MF_MT_MAJOR_TYPE = {48EBA18E-F8C9-4687-BF11-0A74C9F96A8F}
const MF_MT_MAJOR_TYPE: Guid = Guid {
    data1: 0x48EB_A18E,
    data2: 0xF8C9,
    data3: 0x4687,
    data4: [0xBF, 0x11, 0x0A, 0x74, 0xC9, 0xF9, 0x6A, 0x8F],
};

// MFMediaType_Video = {73646976-0000-0010-8000-00AA00389B71}
const MF_MEDIA_TYPE_VIDEO: Guid = Guid {
    data1: 0x7364_6976,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

// MF_MT_SUBTYPE = {F7E34C9A-42E8-4714-B74B-CB29D72C35E5}
const MF_MT_SUBTYPE: Guid = Guid {
    data1: 0xF7E3_4C9A,
    data2: 0x42E8,
    data3: 0x4714,
    data4: [0xB7, 0x4B, 0xCB, 0x29, 0xD7, 0x2C, 0x35, 0xE5],
};

// MFVideoFormat_RGB32 = {00000016-0000-0010-8000-00AA00389B71}
const MF_VIDEO_FORMAT_RGB32: Guid = Guid {
    data1: 0x0000_0016,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

// MF_MT_FRAME_SIZE = {1652C33D-D6B2-4012-B834-72030849A37D}
const MF_MT_FRAME_SIZE: Guid = Guid {
    data1: 0x1652_C33D,
    data2: 0xD6B2,
    data3: 0x4012,
    data4: [0xB8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xA3, 0x7D],
};

// MF_MT_DEFAULT_STRIDE = {644B4E48-1E02-4516-B0EB-F65C32D938B8}
const MF_MT_DEFAULT_STRIDE: Guid = Guid {
    data1: 0x644B_4E48,
    data2: 0x1E02,
    data3: 0x4516,
    data4: [0xB0, 0xEB, 0xF6, 0x5C, 0x32, 0xD9, 0x38, 0xB8],
};

// MF_PD_DURATION = {6C990D33-BB8E-477A-8598-0D5D96FCD88A}
const MF_PD_DURATION: Guid = Guid {
    data1: 0x6C99_0D33,
    data2: 0xBB8E,
    data3: 0x477A,
    data4: [0x85, 0x98, 0x0D, 0x5D, 0x96, 0xFC, 0xD8, 0x8A],
};

#[derive(Default)]
#[repr(C)]
struct PropVariant {
    vt: u16,
    w_reserved1: u16,
    w_reserved2: u16,
    w_reserved3: u16,
    data: [u64; 2],
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
    fn CoUninitialize();
    fn PropVariantClear(pvar: *mut PropVariant) -> i32;
}

#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IMFAttributesVtbl {
    base: IUnknownVtbl,
    _get_item: *const c_void,
    _get_item_type: *const c_void,
    _compare_item: *const c_void,
    _compare: *const c_void,
    get_uint32: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u32) -> i32,
    get_uint64: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u64) -> i32,
    _get_double: *const c_void,
    _get_guid: *const c_void,
    _get_string_length: *const c_void,
    _get_string: *const c_void,
    _get_allocated_string: *const c_void,
    _get_blob_size: *const c_void,
    _get_blob: *const c_void,
    _get_allocated_blob: *const c_void,
    _get_unknown: *const c_void,
    _set_item: *const c_void,
    _delete_item: *const c_void,
    _delete_all_items: *const c_void,
    set_uint32: unsafe extern "system" fn(*mut c_void, *const Guid, u32) -> i32,
    _set_uint64: *const c_void,
    _set_double: *const c_void,
    set_guid: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid) -> i32,
}

#[repr(C)]
struct IMFSourceReaderVtbl {
    base: IUnknownVtbl,
    _get_stream_selection: *const c_void,
    _set_stream_selection: *const c_void,
    _get_native_media_type: *const c_void,
    get_current_media_type: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    set_current_media_type:
        unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut c_void) -> i32,
    set_current_position:
        unsafe extern "system" fn(*mut c_void, *const Guid, *const PropVariant) -> i32,
    read_sample: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        *mut u32,
        *mut u32,
        *mut i64,
        *mut *mut c_void,
    ) -> i32,
    _flush: *const c_void,
    _get_service_for_stream: *const c_void,
    get_presentation_attribute:
        unsafe extern "system" fn(*mut c_void, u32, *const Guid, *mut PropVariant) -> i32,
}

#[repr(C)]
struct IMFSampleVtbl {
    _attrs: [*const c_void; 33],
    _get_sample_flags: *const c_void,
    _set_sample_flags: *const c_void,
    _get_sample_time: *const c_void,
    _set_sample_time: *const c_void,
    _get_sample_duration: *const c_void,
    _set_sample_duration: *const c_void,
    _get_buffer_count: *const c_void,
    _get_buffer_by_index: *const c_void,
    convert_to_contiguous_buffer: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct IMFMediaBufferVtbl {
    base: IUnknownVtbl,
    lock: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> i32,
    unlock: unsafe extern "system" fn(*mut c_void) -> i32,
    _get_current_length: *const c_void,
    _set_current_length: *const c_void,
    _get_max_length: *const c_void,
}

struct ComPtr(*mut c_void);

impl ComPtr {
    unsafe fn vtbl<T>(&self) -> &T {
        &*(*(self.0 as *const *const T))
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let vtbl = self.vtbl::<IUnknownVtbl>();
                (vtbl.release)(self.0);
            }
            self.0 = null_mut();
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

type FnMfStartup = unsafe extern "system" fn(u32, u32) -> i32;
type FnMfShutdown = unsafe extern "system" fn() -> i32;
type FnMfCreateAttributes = unsafe extern "system" fn(*mut *mut c_void, u32) -> i32;
type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type FnMfCreateSourceReaderFromUrl =
    unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut c_void) -> i32;

struct MfApi {
    mfplat: *mut c_void,
    mfreadwrite: *mut c_void,
    shutdown: FnMfShutdown,
    create_attributes: FnMfCreateAttributes,
    create_media_type: FnMfCreateMediaType,
    create_source_reader_from_url: FnMfCreateSourceReaderFromUrl,
    started: bool,
}

impl MfApi {
    unsafe fn load() -> Result<Self, String> {
        let mfplat_w = to_wide_null("mfplat.dll");
        let mfplat = LoadLibraryW(mfplat_w.as_ptr());
        if mfplat.is_null() {
            return Err("Không nạp được mfplat.dll trên hệ thống.".to_string());
        }
        let mfrw_w = to_wide_null("mfreadwrite.dll");
        let mfreadwrite = LoadLibraryW(mfrw_w.as_ptr());
        if mfreadwrite.is_null() {
            FreeLibrary(mfplat);
            return Err("Không nạp được mfreadwrite.dll trên hệ thống.".to_string());
        }

        macro_rules! load_sym {
            ($lib:expr, $name:literal, $ty:ty) => {{
                let ptr = GetProcAddress($lib, concat!($name, "\0").as_ptr());
                if ptr.is_null() {
                    FreeLibrary(mfreadwrite);
                    FreeLibrary(mfplat);
                    return Err(format!("Thiếu hàm Media Foundation: {}", $name));
                }
                std::mem::transmute::<*mut c_void, $ty>(ptr)
            }};
        }

        let startup = load_sym!(mfplat, "MFStartup", FnMfStartup);
        let shutdown = load_sym!(mfplat, "MFShutdown", FnMfShutdown);
        let create_attributes = load_sym!(mfplat, "MFCreateAttributes", FnMfCreateAttributes);
        let create_media_type = load_sym!(mfplat, "MFCreateMediaType", FnMfCreateMediaType);
        let create_source_reader_from_url = load_sym!(
            mfreadwrite,
            "MFCreateSourceReaderFromURL",
            FnMfCreateSourceReaderFromUrl
        );

        let hr = startup(MF_VERSION, MFSTARTUP_NOSOCKET);
        if hr < 0 {
            FreeLibrary(mfreadwrite);
            FreeLibrary(mfplat);
            return Err(format!("MFStartup thất bại (0x{hr:08X})."));
        }
        Ok(Self {
            mfplat,
            mfreadwrite,
            shutdown,
            create_attributes,
            create_media_type,
            create_source_reader_from_url,
            started: true,
        })
    }
}

impl Drop for MfApi {
    fn drop(&mut self) {
        unsafe {
            if self.started {
                let _ = (self.shutdown)();
            }
            if !self.mfreadwrite.is_null() {
                FreeLibrary(self.mfreadwrite);
            }
            if !self.mfplat.is_null() {
                FreeLibrary(self.mfplat);
            }
        }
    }
}

/// Decoded RGBA video frame paired with its presentation timestamp in milliseconds.
pub struct DecodedVideoFrame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub pos_ms: u64,
}

/// Pure Windows Media Foundation video frame reader for local MP4 files.
///
/// Field declaration order is load-bearing: `reader` MUST be dropped before `_api`
/// so `IMFSourceReader::Release` executes prior to `MFShutdown()` and `FreeLibrary()`.
pub struct VideoFrameDecoder {
    reader: Option<ComPtr>,
    _api: Option<MfApi>,
    src_width: usize,
    src_height: usize,
    stride: i32,
    duration_ms: u64,
    com_inited: bool,
}

impl VideoFrameDecoder {
    /// Opens `path` via Media Foundation `IMFSourceReader` configured for RGB32 output.
    pub fn open(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err("Tệp video không tồn tại.".to_string());
        }
        unsafe {
            let co_hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let com_inited = co_hr == 0 || co_hr == 1;

            // Isolate MF setup inside a closure so every `ComPtr` and `MfApi` drops
            // before `CoUninitialize()` runs on error paths.
            let init_res = (|| -> Result<Self, String> {
                let api = MfApi::load()?;

                let mut attrs_raw: *mut c_void = null_mut();
                let hr = (api.create_attributes)(&mut attrs_raw, 1);
                if hr < 0 || attrs_raw.is_null() {
                    return Err(format!("MFCreateAttributes thất bại (0x{hr:08X})."));
                }
                let attrs = ComPtr(attrs_raw);
                let attrs_vtbl = attrs.vtbl::<IMFAttributesVtbl>();
                let _ =
                    (attrs_vtbl.set_uint32)(attrs.0, &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);

                let wide_path: Vec<u16> = path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let mut reader_raw: *mut c_void = null_mut();
                let hr = (api.create_source_reader_from_url)(
                    wide_path.as_ptr(),
                    attrs.0,
                    &mut reader_raw,
                );
                if hr < 0 || reader_raw.is_null() {
                    return Err(format!("Không mở được luồng video (0x{hr:08X})."));
                }
                let reader = ComPtr(reader_raw);
                let reader_vtbl = reader.vtbl::<IMFSourceReaderVtbl>();

                let mut mt_raw: *mut c_void = null_mut();
                let hr = (api.create_media_type)(&mut mt_raw);
                if hr < 0 || mt_raw.is_null() {
                    return Err(format!("MFCreateMediaType thất bại (0x{hr:08X})."));
                }
                let mt = ComPtr(mt_raw);
                let mt_vtbl = mt.vtbl::<IMFAttributesVtbl>();
                let _ = (mt_vtbl.set_guid)(mt.0, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
                let _ = (mt_vtbl.set_guid)(mt.0, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);

                let hr = (reader_vtbl.set_current_media_type)(
                    reader.0,
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    null_mut(),
                    mt.0,
                );
                if hr < 0 {
                    return Err(format!("Không cấu hình được giải mã RGB32 (0x{hr:08X})."));
                }

                let mut cur_mt_raw: *mut c_void = null_mut();
                let hr = (reader_vtbl.get_current_media_type)(
                    reader.0,
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    &mut cur_mt_raw,
                );
                if hr < 0 || cur_mt_raw.is_null() {
                    return Err("Không đọc được kích thước khung hình video.".to_string());
                }
                let cur_mt = ComPtr(cur_mt_raw);
                let cur_vtbl = cur_mt.vtbl::<IMFAttributesVtbl>();
                let mut frame_size: u64 = 0;
                if (cur_vtbl.get_uint64)(cur_mt.0, &MF_MT_FRAME_SIZE, &mut frame_size) < 0 {
                    return Err("Video không có kích thước khung hình hợp lệ.".to_string());
                }
                let src_width = ((frame_size >> 32) & 0xFFFF_FFFF) as usize;
                let src_height = (frame_size & 0xFFFF_FFFF) as usize;
                if src_width == 0 || src_height == 0 || src_width > 7680 || src_height > 4320 {
                    return Err("Kích thước video vượt quá giới hạn hỗ trợ.".to_string());
                }

                let mut stride_u32: u32 = (src_width * 4) as u32;
                let _ = (cur_vtbl.get_uint32)(cur_mt.0, &MF_MT_DEFAULT_STRIDE, &mut stride_u32);
                let stride = stride_u32 as i32;

                let mut dur_var = PropVariant::default();
                let mut duration_ms = 0u64;
                if (reader_vtbl.get_presentation_attribute)(
                    reader.0,
                    MF_SOURCE_READER_MEDIASOURCE,
                    &MF_PD_DURATION,
                    &mut dur_var,
                ) >= 0
                {
                    if dur_var.vt == 21 || dur_var.vt == 20 {
                        duration_ms = dur_var.data[0] / 10_000;
                    }
                    let _ = PropVariantClear(&mut dur_var);
                }

                Ok(Self {
                    reader: Some(reader),
                    _api: Some(api),
                    src_width,
                    src_height,
                    stride,
                    duration_ms,
                    com_inited,
                })
            })();

            if init_res.is_err() && com_inited {
                CoUninitialize();
            }
            init_res
        }
    }

    /// Total video duration in milliseconds (`0` when stream metadata omits duration).
    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// Seeks the video stream to `pos_ms` milliseconds.
    pub fn seek_ms(&mut self, pos_ms: u64) -> Result<(), String> {
        let reader = self
            .reader
            .as_ref()
            .ok_or_else(|| "Luồng video đã đóng.".to_string())?;
        const VT_I8: u16 = 20;
        let mut var = PropVariant {
            vt: VT_I8,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data: [pos_ms.saturating_mul(10_000), 0],
        };
        let hr = unsafe {
            let vtbl = reader.vtbl::<IMFSourceReaderVtbl>();
            (vtbl.set_current_position)(reader.0, &GUID_NULL, &var)
        };
        let _ = unsafe { PropVariantClear(&mut var) };
        if hr < 0 {
            return Err(format!("Tua video thất bại (0x{hr:08X})."));
        }
        Ok(())
    }

    /// Reads the next decoded RGBA video frame, or `Ok(None)` at end-of-stream.
    pub fn next_frame(&mut self) -> Result<Option<DecodedVideoFrame>, String> {
        let reader = self
            .reader
            .as_ref()
            .ok_or_else(|| "Luồng video đã đóng.".to_string())?;
        unsafe {
            let reader_vtbl = reader.vtbl::<IMFSourceReaderVtbl>();
            let mut empty_reads = 0u32;
            loop {
                let mut stream_idx: u32 = 0;
                let mut flags: u32 = 0;
                let mut timestamp_100ns: i64 = 0;
                let mut sample_raw: *mut c_void = null_mut();
                let hr = (reader_vtbl.read_sample)(
                    reader.0,
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    0,
                    &mut stream_idx,
                    &mut flags,
                    &mut timestamp_100ns,
                    &mut sample_raw,
                );
                if hr < 0 {
                    return Err(format!("Giải mã khung hình video lỗi (0x{hr:08X})."));
                }
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                    if !sample_raw.is_null() {
                        drop(ComPtr(sample_raw));
                    }
                    return Ok(None);
                }
                if sample_raw.is_null() {
                    empty_reads += 1;
                    if empty_reads > 128 {
                        return Ok(None);
                    }
                    continue;
                }
                empty_reads = 0;
                let sample = ComPtr(sample_raw);
                let sample_vtbl = sample.vtbl::<IMFSampleVtbl>();
                let mut buf_raw: *mut c_void = null_mut();
                let hr = (sample_vtbl.convert_to_contiguous_buffer)(sample.0, &mut buf_raw);
                if hr < 0 || buf_raw.is_null() {
                    continue;
                }
                let buf = ComPtr(buf_raw);
                let buf_vtbl = buf.vtbl::<IMFMediaBufferVtbl>();
                let mut data_ptr: *mut u8 = null_mut();
                let mut max_len: u32 = 0;
                let mut cur_len: u32 = 0;
                if (buf_vtbl.lock)(buf.0, &mut data_ptr, &mut max_len, &mut cur_len) < 0
                    || data_ptr.is_null()
                {
                    continue;
                }
                let slice = std::slice::from_raw_parts(data_ptr, cur_len as usize);
                let frame = convert_rgb32_to_rgba(
                    slice,
                    self.src_width,
                    self.src_height,
                    self.stride,
                    timestamp_100ns.max(0) as u64 / 10_000,
                );
                let _ = (buf_vtbl.unlock)(buf.0);
                if let Some(f) = frame {
                    return Ok(Some(f));
                }
            }
        }
    }
}

impl Drop for VideoFrameDecoder {
    fn drop(&mut self) {
        // Explicit order: release IMFSourceReader -> MFShutdown/FreeLibrary -> CoUninitialize.
        drop(self.reader.take());
        drop(self._api.take());
        if self.com_inited {
            unsafe { CoUninitialize() };
        }
    }
}

fn convert_rgb32_to_rgba(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    raw_stride: i32,
    pos_ms: u64,
) -> Option<DecodedVideoFrame> {
    let abs_stride = raw_stride.unsigned_abs() as usize;
    let row_bytes = src_w.checked_mul(4)?;
    let step_bytes = abs_stride.max(row_bytes);
    if src.len() < step_bytes.checked_mul(src_h)? {
        return None;
    }

    let step = if src_w > MAX_VIDEO_OUT_DIM || src_h > MAX_VIDEO_OUT_DIM {
        let sx = src_w.div_ceil(MAX_VIDEO_OUT_DIM);
        let sy = src_h.div_ceil(MAX_VIDEO_OUT_DIM);
        sx.max(sy).max(1)
    } else {
        1
    };
    let out_w = (src_w / step).max(1);
    let out_h = (src_h / step).max(1);
    let mut rgba = vec![0u8; out_w * out_h * 4];
    let bottom_up = raw_stride < 0;

    for oy in 0..out_h {
        let sy = oy * step;
        let row_idx = if bottom_up { src_h - 1 - sy } else { sy };
        let row = &src[row_idx * step_bytes..row_idx * step_bytes + row_bytes];
        for ox in 0..out_w {
            let sx = ox * step * 4;
            let dst = (oy * out_w + ox) * 4;
            rgba[dst] = row[sx + 2];
            rgba[dst + 1] = row[sx + 1];
            rgba[dst + 2] = row[sx];
            rgba[dst + 3] = 255;
        }
    }

    Some(DecodedVideoFrame {
        width: out_w,
        height: out_h,
        rgba,
        pos_ms,
    })
}

/// Self-check verifying Windows Media Foundation DLLs and COM attributes initialize cleanly.
pub fn self_check_media_foundation() -> Result<(), String> {
    unsafe {
        let co_hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let com_inited = co_hr == 0 || co_hr == 1;
        let api = MfApi::load()?;
        let mut attrs_raw: *mut c_void = null_mut();
        let hr = (api.create_attributes)(&mut attrs_raw, 1);
        if hr < 0 || attrs_raw.is_null() {
            if com_inited {
                CoUninitialize();
            }
            return Err(format!("MFCreateAttributes self-check failed (0x{hr:08X})"));
        }
        let attrs = ComPtr(attrs_raw);
        let mut mt_raw: *mut c_void = null_mut();
        let hr2 = (api.create_media_type)(&mut mt_raw);
        if hr2 < 0 || mt_raw.is_null() {
            drop(attrs);
            if com_inited {
                CoUninitialize();
            }
            return Err(format!("MFCreateMediaType self-check failed (0x{hr2:08X})"));
        }
        let mt = ComPtr(mt_raw);
        drop(mt);
        drop(attrs);
        drop(api);
        if com_inited {
            CoUninitialize();
        }
        Ok(())
    }
}
