use libloading::{Library, Symbol};
use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

// --- Minimal libmpv C API v2 ABI definitions ---

#[repr(C)]
pub struct MpvHandle {
    _private: [u8; 0],
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;

const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_START_FILE: c_int = 6;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

type FnMpvCreate = unsafe extern "C" fn() -> *mut MpvHandle;
type FnMpvInitialize = unsafe extern "C" fn(*mut MpvHandle) -> c_int;
type FnMpvTerminateDestroy = unsafe extern "C" fn(*mut MpvHandle);
type FnMpvErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnMpvClientApiVersion = unsafe extern "C" fn() -> c_ulong;
type FnMpvFree = unsafe extern "C" fn(*mut c_void);
type FnMpvSetOptionString = unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnMpvSetPropertyString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnMpvGetPropertyString = unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> *mut c_char;
type FnMpvSetProperty =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnMpvCommand = unsafe extern "C" fn(*mut MpvHandle, *const *const c_char) -> c_int;
type FnMpvCommandAsync = unsafe extern "C" fn(*mut MpvHandle, u64, *const *const c_char) -> c_int;
type FnMpvObserveProperty =
    unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int) -> c_int;
type FnMpvWaitEvent = unsafe extern "C" fn(*mut MpvHandle, f64) -> *mut MpvEvent;
type FnMpvWakeup = unsafe extern "C" fn(*mut MpvHandle);

struct MpvApi {
    _lib: Library,
    mpv_create: FnMpvCreate,
    mpv_initialize: FnMpvInitialize,
    mpv_terminate_destroy: FnMpvTerminateDestroy,
    mpv_error_string: FnMpvErrorString,
    mpv_client_api_version: FnMpvClientApiVersion,
    mpv_free: FnMpvFree,
    mpv_set_option_string: FnMpvSetOptionString,
    mpv_set_property_string: FnMpvSetPropertyString,
    mpv_get_property_string: FnMpvGetPropertyString,
    mpv_set_property: FnMpvSetProperty,
    mpv_command: FnMpvCommand,
    mpv_command_async: FnMpvCommandAsync,
    mpv_observe_property: FnMpvObserveProperty,
    mpv_wait_event: FnMpvWaitEvent,
    mpv_wakeup: FnMpvWakeup,
}

unsafe impl Send for MpvApi {}
unsafe impl Sync for MpvApi {}

impl MpvApi {
    unsafe fn load_from(path_or_name: &str) -> Result<Self, String> {
        let lib = Library::new(path_or_name).map_err(|e| format!("{path_or_name}: {e}"))?;

        macro_rules! load_sym {
            ($name:ident, $ty:ty) => {{
                let sym: Symbol<$ty> = lib
                    .get(concat!(stringify!($name), "\0").as_bytes())
                    .map_err(|e| format!("Missing symbol {}: {e}", stringify!($name)))?;
                *sym
            }};
        }

        Ok(Self {
            mpv_create: load_sym!(mpv_create, FnMpvCreate),
            mpv_initialize: load_sym!(mpv_initialize, FnMpvInitialize),
            mpv_terminate_destroy: load_sym!(mpv_terminate_destroy, FnMpvTerminateDestroy),
            mpv_error_string: load_sym!(mpv_error_string, FnMpvErrorString),
            mpv_client_api_version: load_sym!(mpv_client_api_version, FnMpvClientApiVersion),
            mpv_free: load_sym!(mpv_free, FnMpvFree),
            mpv_set_option_string: load_sym!(mpv_set_option_string, FnMpvSetOptionString),
            mpv_set_property_string: load_sym!(mpv_set_property_string, FnMpvSetPropertyString),
            mpv_get_property_string: load_sym!(mpv_get_property_string, FnMpvGetPropertyString),
            mpv_set_property: load_sym!(mpv_set_property, FnMpvSetProperty),
            mpv_command: load_sym!(mpv_command, FnMpvCommand),
            mpv_command_async: load_sym!(mpv_command_async, FnMpvCommandAsync),
            mpv_observe_property: load_sym!(mpv_observe_property, FnMpvObserveProperty),
            mpv_wait_event: load_sym!(mpv_wait_event, FnMpvWaitEvent),
            mpv_wakeup: load_sym!(mpv_wakeup, FnMpvWakeup),
            _lib: lib,
        })
    }

    fn err_str(&self, code: c_int) -> String {
        unsafe {
            let ptr = (self.mpv_error_string)(code);
            if ptr.is_null() {
                format!("mpv error {code}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    fn api_version_string(&self) -> String {
        let ver = unsafe { (self.mpv_client_api_version)() } as u64;
        format!("{}.{}", ver >> 16, ver & 0xFFFF)
    }
}

struct MpvCore {
    api: Arc<MpvApi>,
    handle: *mut MpvHandle,
    library_path: String,
    api_version: String,
    vo: String,
    hwdec: String,
    stop_flag: Arc<AtomicBool>,
    event_thread: Option<JoinHandle<()>>,
    hflip: bool,
    vflip: bool,
    normalize: bool,
    ab_loop_a: Option<f64>,
    ab_loop_b: Option<f64>,
}

// libmpv guarantees mpv_handle is thread-safe for concurrent property/command access.
unsafe impl Send for MpvCore {}
unsafe impl Sync for MpvCore {}

impl MpvCore {
    fn set_prop_str(&self, name: &str, value: &str) -> Result<(), String> {
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let cval = CString::new(value).map_err(|e| e.to_string())?;
        let rc = unsafe { (self.api.mpv_set_property_string)(self.handle, cname.as_ptr(), cval.as_ptr()) };
        if rc < 0 {
            Err(format!("mpv set {name}={value}: {}", self.api.err_str(rc)))
        } else {
            Ok(())
        }
    }

    fn set_prop_flag(&self, name: &str, value: bool) -> Result<(), String> {
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let mut flag: c_int = if value { 1 } else { 0 };
        let rc = unsafe {
            (self.api.mpv_set_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast(),
            )
        };
        if rc < 0 {
            Err(format!("mpv set flag {name}={value}: {}", self.api.err_str(rc)))
        } else {
            Ok(())
        }
    }

    fn set_prop_double(&self, name: &str, value: f64) -> Result<(), String> {
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let mut v = value;
        let rc = unsafe {
            (self.api.mpv_set_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut v as *mut f64).cast(),
            )
        };
        if rc < 0 {
            Err(format!("mpv set double {name}={value}: {}", self.api.err_str(rc)))
        } else {
            Ok(())
        }
    }

    fn set_prop_i64(&self, name: &str, value: i64) -> Result<(), String> {
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let mut v = value;
        let rc = unsafe {
            (self.api.mpv_set_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut v as *mut i64).cast(),
            )
        };
        if rc < 0 {
            Err(format!("mpv set i64 {name}={value}: {}", self.api.err_str(rc)))
        } else {
            Ok(())
        }
    }

    fn get_prop_str(&self, name: &str) -> Option<String> {
        let cname = CString::new(name).ok()?;
        unsafe {
            let ptr = (self.api.mpv_get_property_string)(self.handle, cname.as_ptr());
            if ptr.is_null() {
                None
            } else {
                let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
                (self.api.mpv_free)(ptr.cast());
                Some(s)
            }
        }
    }

    fn command(&self, args: &[&str]) -> Result<(), String> {
        let cstrings: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe { (self.api.mpv_command)(self.handle, ptrs.as_ptr()) };
        if rc < 0 {
            Err(format!("mpv command {:?}: {}", args, self.api.err_str(rc)))
        } else {
            Ok(())
        }
    }

    fn command_async(&self, args: &[&str]) -> Result<(), String> {
        let cstrings: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe { (self.api.mpv_command_async)(self.handle, 0, ptrs.as_ptr()) };
        if rc < 0 {
            Err(format!("mpv command_async {:?}: {}", args, self.api.err_str(rc)))
        } else {
            Ok(())
        }
    }

    fn observe(&self, name: &str, format: c_int) {
        if let Ok(cname) = CString::new(name) {
            unsafe {
                (self.api.mpv_observe_property)(self.handle, 0, cname.as_ptr(), format);
            }
        }
    }

    fn replace_labeled_filter(&self, kind: &str, label: &str, filter: Option<&str>) -> Result<(), String> {
        // Remove previous labeled filter if present (ignore errors when absent)
        let _ = self.command(&[kind, "remove", &format!("@{label}")]);
        if let Some(f) = filter {
            self.command(&[kind, "add", &format!("@{label}:{f}")])?;
        }
        Ok(())
    }
}

impl Drop for MpvCore {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        unsafe {
            (self.api.mpv_wakeup)(self.handle);
        }
        if let Some(join) = self.event_thread.take() {
            let _ = join.join();
        }
        unsafe {
            (self.api.mpv_terminate_destroy)(self.handle);
        }
    }
}

// --- Public DTOs ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MpvStatus {
    pub available: bool,
    pub initialized: bool,
    pub library_path: Option<String>,
    pub api_version: Option<String>,
    pub vo: Option<String>,
    pub hwdec: Option<String>,
    pub wid_attached: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MpvStateEvent {
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub buffering: bool,
    pub eof: bool,
    pub volume: f64,
    pub mute: bool,
    pub speed: f64,
    pub ab_loop_a: Option<f64>,
    pub ab_loop_b: Option<f64>,
    pub media_title: Option<String>,
    pub path: Option<String>,
    pub track_count: usize,
    pub chapter_count: usize,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MpvTrack {
    pub id: i64,
    #[serde(rename = "type")]
    pub track_type: String,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
    pub default: bool,
    pub forced: bool,
    pub external: bool,
    pub channels: Option<i64>,
    pub sample_rate: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MpvChapter {
    pub index: usize,
    pub title: String,
    pub time: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MpvMediaInfo {
    pub path: Option<String>,
    pub media_title: Option<String>,
    pub file_format: Option<String>,
    pub file_size: Option<u64>,
    pub duration: f64,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub hwdec_current: Option<String>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub fps: Option<f64>,
    pub pixel_format: Option<String>,
    pub primaries: Option<String>,
    pub gamma: Option<String>,
    pub color_matrix: Option<String>,
    pub is_hdr: bool,
    pub audio_channels: Option<i64>,
    pub audio_sample_rate: Option<i64>,
    pub video_bitrate: Option<i64>,
    pub audio_bitrate: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SubStyleOptions {
    pub size: Option<f64>,
    pub font: Option<String>,
    pub color: Option<String>,
    pub back_color: Option<String>,
    pub border_size: Option<f64>,
    pub border_color: Option<String>,
    pub pos: Option<i64>,
    pub bold: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ColorAdjustOptions {
    pub brightness: Option<i64>,
    pub contrast: Option<i64>,
    pub gamma: Option<i64>,
    pub saturation: Option<i64>,
    pub hue: Option<i64>,
}

// --- Managed State ---

pub struct MpvState {
    core: Mutex<Option<MpvCore>>,
    last_error: Mutex<Option<String>>,
    wid_attached: AtomicBool,
    pending_wid: Mutex<Option<i64>>,
}

impl Default for MpvState {
    fn default() -> Self {
        Self {
            core: Mutex::new(None),
            last_error: Mutex::new(None),
            wid_attached: AtomicBool::new(false),
            pending_wid: Mutex::new(None),
        }
    }
}

fn candidate_library_paths(app: Option<&AppHandle>) -> Vec<String> {
    let mut candidates = Vec::new();

    #[cfg(target_os = "windows")]
    let names: &[&str] = &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"];
    #[cfg(target_os = "linux")]
    let names: &[&str] = &["libmpv.so.2", "libmpv.so.1", "libmpv.so"];
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let names: &[&str] = &["libmpv.so.2", "libmpv.so"];

    // 1. Explicit MPV_LIB_DIR env override
    if let Ok(dir) = std::env::var("MPV_LIB_DIR") {
        let p = Path::new(&dir);
        for name in names {
            candidates.push(p.join(name).to_string_lossy().into_owned());
        }
    }

    // 2. Executable directory (bundled release layout)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in names {
                candidates.push(dir.join(name).to_string_lossy().into_owned());
            }
        }
    }

    // 3. App data bin dir (%APPDATA%/.../bin) & ~/ViveStream/bin
    if let Some(handle) = app {
        if let Ok(bin_dir) = crate::system::get_bin_dir(handle) {
            for name in names {
                candidates.push(bin_dir.join(name).to_string_lossy().into_owned());
            }
        }
        if let Ok(base_dir) = crate::system::get_base_dir(handle) {
            let legacy_bin = base_dir.join("bin");
            for name in names {
                candidates.push(legacy_bin.join(name).to_string_lossy().into_owned());
            }
        }
    }

    // 4. Bare names for OS dynamic linker / PATH search
    for name in names {
        candidates.push((*name).to_string());
    }

    candidates
}

fn load_mpv_api(app: Option<&AppHandle>) -> Result<(Arc<MpvApi>, String), String> {
    let mut errors = Vec::new();
    for candidate in candidate_library_paths(app) {
        // Skip absolute paths that do not exist to keep error messages concise
        let p = PathBuf::from(&candidate);
        if p.is_absolute() && !p.exists() {
            continue;
        }
        match unsafe { MpvApi::load_from(&candidate) } {
            Ok(api) => return Ok((Arc::new(api), candidate)),
            Err(e) => errors.push(e),
        }
    }
    Err(format!(
        "libmpv not found (see docs/vivestream-next/LIBMPV_SETUP.md). Tried: {}",
        errors.join("; ")
    ))
}

fn apply_default_options(
    api: &MpvApi,
    handle: *mut MpvHandle,
    vo: &str,
    wid: Option<i64>,
) -> Result<(), String> {
    let opts: &[(&str, &str)] = &[
        ("hwdec", "auto-safe"),
        ("vo", vo),
        ("keep-open", "yes"),
        ("osc", "no"),
        ("osd-level", "0"),
        ("sub-auto", "fuzzy"),
        ("audio-pitch-correction", "yes"),
        ("tone-mapping", "auto"),
        ("volume-max", "200"),
        ("input-default-bindings", "no"),
        ("input-vo-keyboard", "no"),
        ("idle", "yes"),
        ("force-window", if wid.is_some() { "immediate" } else { "no" }),
        ("ytdl", "no"),
        ("hr-seek", "yes"),
        ("save-position-on-quit", "no"),
    ];
    for (k, v) in opts {
        let ck = CString::new(*k).map_err(|e| e.to_string())?;
        let cv = CString::new(*v).map_err(|e| e.to_string())?;
        let rc = unsafe { (api.mpv_set_option_string)(handle, ck.as_ptr(), cv.as_ptr()) };
        if rc < 0 {
            // Non-fatal for optional properties across mpv versions
            eprintln!("[libmpv] option {k}={v} warning: {}", api.err_str(rc));
        }
    }
    if let Some(id) = wid {
        let ck = CString::new("wid").map_err(|e| e.to_string())?;
        let cv = CString::new(id.to_string()).map_err(|e| e.to_string())?;
        let rc = unsafe { (api.mpv_set_option_string)(handle, ck.as_ptr(), cv.as_ptr()) };
        if rc < 0 {
            eprintln!("[libmpv] option wid={id} warning: {}", api.err_str(rc));
        }
    }
    Ok(())
}

fn spawn_event_loop(
    app: AppHandle,
    api: Arc<MpvApi>,
    handle_addr: usize,
    stop_flag: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let handle = handle_addr as *mut MpvHandle;
        let mut state = MpvStateEvent {
            volume: 100.0,
            speed: 1.0,
            ..Default::default()
        };
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut dirty_time = false;

        while !stop_flag.load(Ordering::SeqCst) {
            let ev_ptr = unsafe { (api.mpv_wait_event)(handle, 0.1) };
            if ev_ptr.is_null() {
                continue;
            }
            let ev = unsafe { &*ev_ptr };
            let mut emit_now = false;

            match ev.event_id {
                MPV_EVENT_NONE => {
                    if dirty_time && last_emit.elapsed() >= Duration::from_millis(66) {
                        state.reason = "time-pos".to_string();
                        let _ = app.emit("mpv-state", &state);
                        last_emit = Instant::now();
                        dirty_time = false;
                    }
                }
                MPV_EVENT_SHUTDOWN => break,
                MPV_EVENT_START_FILE => {
                    state.eof = false;
                    state.buffering = true;
                    state.reason = "start-file".to_string();
                    emit_now = true;
                }
                MPV_EVENT_FILE_LOADED => {
                    state.buffering = false;
                    state.eof = false;
                    state.reason = "file-loaded".to_string();
                    emit_now = true;
                }
                MPV_EVENT_END_FILE => {
                    state.eof = true;
                    state.buffering = false;
                    state.reason = "end-file".to_string();
                    emit_now = true;
                }
                MPV_EVENT_VIDEO_RECONFIG | MPV_EVENT_PLAYBACK_RESTART => {
                    state.reason = "reconfig".to_string();
                    emit_now = true;
                }
                MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                    let prop = unsafe { &*(ev.data as *const MpvEventProperty) };
                    if prop.name.is_null() || prop.data.is_null() {
                        continue;
                    }
                    let name = unsafe { CStr::from_ptr(prop.name).to_string_lossy() };
                    match (name.as_ref(), prop.format) {
                        ("time-pos", MPV_FORMAT_DOUBLE) => {
                            state.time_pos = unsafe { *(prop.data as *const f64) };
                            if last_emit.elapsed() >= Duration::from_millis(66) {
                                state.reason = "time-pos".to_string();
                                emit_now = true;
                            } else {
                                dirty_time = true;
                            }
                        }
                        ("duration", MPV_FORMAT_DOUBLE) => {
                            state.duration = unsafe { *(prop.data as *const f64) };
                            state.reason = "duration".to_string();
                            emit_now = true;
                        }
                        ("pause", MPV_FORMAT_FLAG) => {
                            state.paused = unsafe { *(prop.data as *const c_int) != 0 };
                            state.reason = "pause".to_string();
                            emit_now = true;
                        }
                        ("paused-for-cache", MPV_FORMAT_FLAG) => {
                            state.buffering = unsafe { *(prop.data as *const c_int) != 0 };
                            state.reason = "buffering".to_string();
                            emit_now = true;
                        }
                        ("eof-reached", MPV_FORMAT_FLAG) => {
                            state.eof = unsafe { *(prop.data as *const c_int) != 0 };
                            state.reason = "eof".to_string();
                            emit_now = true;
                        }
                        ("volume", MPV_FORMAT_DOUBLE) => {
                            state.volume = unsafe { *(prop.data as *const f64) };
                            state.reason = "volume".to_string();
                            emit_now = true;
                        }
                        ("mute", MPV_FORMAT_FLAG) => {
                            state.mute = unsafe { *(prop.data as *const c_int) != 0 };
                            state.reason = "mute".to_string();
                            emit_now = true;
                        }
                        ("speed", MPV_FORMAT_DOUBLE) => {
                            state.speed = unsafe { *(prop.data as *const f64) };
                            state.reason = "speed".to_string();
                            emit_now = true;
                        }
                        ("ab-loop-a", MPV_FORMAT_DOUBLE) => {
                            state.ab_loop_a = Some(unsafe { *(prop.data as *const f64) });
                            state.reason = "ab-loop".to_string();
                            emit_now = true;
                        }
                        ("ab-loop-b", MPV_FORMAT_DOUBLE) => {
                            state.ab_loop_b = Some(unsafe { *(prop.data as *const f64) });
                            state.reason = "ab-loop".to_string();
                            emit_now = true;
                        }
                        ("media-title", MPV_FORMAT_STRING) => {
                            let cstr_ptr = unsafe { *(prop.data as *const *const c_char) };
                            if !cstr_ptr.is_null() {
                                state.media_title = Some(
                                    unsafe { CStr::from_ptr(cstr_ptr) }
                                        .to_string_lossy()
                                        .into_owned(),
                                );
                                state.reason = "media-title".to_string();
                                emit_now = true;
                            }
                        }
                        ("path", MPV_FORMAT_STRING) => {
                            let cstr_ptr = unsafe { *(prop.data as *const *const c_char) };
                            if !cstr_ptr.is_null() {
                                state.path = Some(
                                    unsafe { CStr::from_ptr(cstr_ptr) }
                                        .to_string_lossy()
                                        .into_owned(),
                                );
                                state.reason = "path".to_string();
                                emit_now = true;
                            }
                        }
                        ("track-list/count", MPV_FORMAT_INT64) => {
                            state.track_count =
                                (unsafe { *(prop.data as *const i64) }).max(0) as usize;
                            state.reason = "tracks".to_string();
                            emit_now = true;
                        }
                        ("chapter-list/count", MPV_FORMAT_INT64) => {
                            state.chapter_count =
                                (unsafe { *(prop.data as *const i64) }).max(0) as usize;
                            state.reason = "chapters".to_string();
                            emit_now = true;
                        }
                        ("video-codec", MPV_FORMAT_STRING) => {
                            let cstr_ptr = unsafe { *(prop.data as *const *const c_char) };
                            if !cstr_ptr.is_null() {
                                state.video_codec = Some(
                                    unsafe { CStr::from_ptr(cstr_ptr) }
                                        .to_string_lossy()
                                        .into_owned(),
                                );
                                state.reason = "codec".to_string();
                                emit_now = true;
                            }
                        }
                        ("audio-codec-name", MPV_FORMAT_STRING) => {
                            let cstr_ptr = unsafe { *(prop.data as *const *const c_char) };
                            if !cstr_ptr.is_null() {
                                state.audio_codec = Some(
                                    unsafe { CStr::from_ptr(cstr_ptr) }
                                        .to_string_lossy()
                                        .into_owned(),
                                );
                                state.reason = "codec".to_string();
                                emit_now = true;
                            }
                        }
                        ("width", MPV_FORMAT_INT64) => {
                            let w = unsafe { *(prop.data as *const i64) };
                            state.width = if w > 0 { Some(w as u64) } else { None };
                            state.reason = "dimensions".to_string();
                            emit_now = true;
                        }
                        ("height", MPV_FORMAT_INT64) => {
                            let h = unsafe { *(prop.data as *const i64) };
                            state.height = if h > 0 { Some(h as u64) } else { None };
                            state.reason = "dimensions".to_string();
                            emit_now = true;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }

            if emit_now {
                let _ = app.emit("mpv-state", &state);
                last_emit = Instant::now();
                dirty_time = false;
            }
        }
    })
}

fn ensure_core_initialized(
    app: &AppHandle,
    mpv_state: &MpvState,
) -> Result<(), String> {
    let mut guard = mpv_state.core.lock().map_err(|_| "MpvState mutex poisoned")?;
    if guard.is_some() {
        return Ok(());
    }

    let (api, lib_path) = match load_mpv_api(Some(app)) {
        Ok(res) => res,
        Err(err) => {
            if let Ok(mut e) = mpv_state.last_error.lock() {
                *e = Some(err.clone());
            }
            return Err(err);
        }
    };

    let api_version = api.api_version_string();
    let pending_wid = mpv_state.pending_wid.lock().ok().and_then(|g| *g);
    let vo_candidates = ["gpu-next", "gpu"];
    let mut init_err = String::new();

    for vo in vo_candidates {
        let handle = unsafe { (api.mpv_create)() };
        if handle.is_null() {
            init_err = "mpv_create returned null".to_string();
            break;
        }
        apply_default_options(&api, handle, vo, pending_wid)?;
        let rc = unsafe { (api.mpv_initialize)(handle) };
        if rc >= 0 {
            let stop_flag = Arc::new(AtomicBool::new(false));
            let mut core = MpvCore {
                api: api.clone(),
                handle,
                library_path: lib_path,
                api_version,
                vo: vo.to_string(),
                hwdec: "auto-safe".to_string(),
                stop_flag: stop_flag.clone(),
                event_thread: None,
                hflip: false,
                vflip: false,
                normalize: false,
                ab_loop_a: None,
                ab_loop_b: None,
            };

            core.observe("time-pos", MPV_FORMAT_DOUBLE);
            core.observe("duration", MPV_FORMAT_DOUBLE);
            core.observe("pause", MPV_FORMAT_FLAG);
            core.observe("paused-for-cache", MPV_FORMAT_FLAG);
            core.observe("eof-reached", MPV_FORMAT_FLAG);
            core.observe("volume", MPV_FORMAT_DOUBLE);
            core.observe("mute", MPV_FORMAT_FLAG);
            core.observe("speed", MPV_FORMAT_DOUBLE);
            core.observe("ab-loop-a", MPV_FORMAT_DOUBLE);
            core.observe("ab-loop-b", MPV_FORMAT_DOUBLE);
            core.observe("media-title", MPV_FORMAT_STRING);
            core.observe("path", MPV_FORMAT_STRING);
            core.observe("track-list/count", MPV_FORMAT_INT64);
            core.observe("chapter-list/count", MPV_FORMAT_INT64);
            core.observe("video-codec", MPV_FORMAT_STRING);
            core.observe("audio-codec-name", MPV_FORMAT_STRING);
            core.observe("width", MPV_FORMAT_INT64);
            core.observe("height", MPV_FORMAT_INT64);

            core.event_thread = Some(spawn_event_loop(
                app.clone(),
                api,
                handle as usize,
                stop_flag,
            ));

            if let Ok(mut e) = mpv_state.last_error.lock() {
                *e = None;
            }
            *guard = Some(core);
            return Ok(());
        } else {
            init_err = format!("mpv_initialize (vo={vo}): {}", api.err_str(rc));
            unsafe {
                (api.mpv_terminate_destroy)(handle);
            }
        }
    }

    if let Ok(mut e) = mpv_state.last_error.lock() {
        *e = Some(init_err.clone());
    }
    Err(init_err)
}

fn with_core<T, F>(app: &AppHandle, state: &MpvState, f: F) -> Result<T, String>
where
    F: FnOnce(&mut MpvCore) -> Result<T, String>,
{
    ensure_core_initialized(app, state)?;
    let mut guard = state.core.lock().map_err(|_| "MpvState mutex poisoned")?;
    let core = guard.as_mut().ok_or("libmpv is not initialized")?;
    f(core)
}

// --- Helper builders (unit-testable without libmpv installed) ---

/// Build an FFmpeg `lavfi` 10-band graphic equalizer filter string from gains in dB (-12..+12).
pub fn build_audio_eq_filter(gains_db: &[f64]) -> Option<String> {
    const FREQS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
    let parts: Vec<String> = gains_db
        .iter()
        .take(FREQS.len())
        .enumerate()
        .filter_map(|(idx, &gain)| {
            let clamped = gain.clamp(-12.0, 12.0);
            if clamped.abs() < 0.05 {
                None
            } else {
                Some(format!(
                    "equalizer=f={}:width_type=o:width=1:g={clamped:.2}",
                    FREQS[idx]
                ))
            }
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(format!("lavfi=[{}]", parts.join(",")))
    }
}

/// Normalize an aspect ratio string for mpv (`auto`, `16:9`, `4:3`, `21:9`, etc.).
pub fn normalize_aspect_arg(aspect: &str) -> String {
    let trimmed = aspect.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" | "auto" | "default" | "-1" => "-1".to_string(),
        other => other.to_string(),
    }
}

// --- Tauri Commands ---

#[tauri::command]
pub fn mpv_get_status(app: AppHandle, state: State<'_, MpvState>) -> MpvStatus {
    let guard = match state.core.lock() {
        Ok(g) => g,
        Err(_) => {
            return MpvStatus {
                available: false,
                initialized: false,
                library_path: None,
                api_version: None,
                vo: None,
                hwdec: None,
                wid_attached: false,
                error: Some("MpvState mutex poisoned".to_string()),
            }
        }
    };

    if let Some(core) = guard.as_ref() {
        return MpvStatus {
            available: true,
            initialized: true,
            library_path: Some(core.library_path.clone()),
            api_version: Some(core.api_version.clone()),
            vo: Some(core.vo.clone()),
            hwdec: Some(core.hwdec.clone()),
            wid_attached: state.wid_attached.load(Ordering::SeqCst),
            error: None,
        };
    }
    drop(guard);

    // Probe library availability without creating an mpv window yet
    match load_mpv_api(Some(&app)) {
        Ok((api, path)) => MpvStatus {
            available: true,
            initialized: false,
            library_path: Some(path),
            api_version: Some(api.api_version_string()),
            vo: Some("gpu-next".to_string()),
            hwdec: Some("auto-safe".to_string()),
            wid_attached: false,
            error: state.last_error.lock().ok().and_then(|e| e.clone()),
        },
        Err(err) => MpvStatus {
            available: false,
            initialized: false,
            library_path: None,
            api_version: None,
            vo: None,
            hwdec: None,
            wid_attached: false,
            error: Some(err),
        },
    }
}

#[tauri::command]
pub fn mpv_ensure_initialized(
    app: AppHandle,
    state: State<'_, MpvState>,
) -> Result<MpvStatus, String> {
    ensure_core_initialized(&app, &state)?;
    Ok(mpv_get_status(app, state))
}

#[tauri::command]
pub fn mpv_load_file(
    app: AppHandle,
    state: State<'_, MpvState>,
    path: String,
    append: Option<bool>,
) -> Result<(), String> {
    let mode = if append.unwrap_or(false) {
        "append-play"
    } else {
        "replace"
    };
    with_core(&app, &state, |core| {
        core.command_async(&["loadfile", &path, mode])
    })
}

#[tauri::command]
pub fn mpv_play(app: AppHandle, state: State<'_, MpvState>) -> Result<(), String> {
    with_core(&app, &state, |core| core.set_prop_flag("pause", false))
}

#[tauri::command]
pub fn mpv_pause(app: AppHandle, state: State<'_, MpvState>) -> Result<(), String> {
    with_core(&app, &state, |core| core.set_prop_flag("pause", true))
}

#[tauri::command]
pub fn mpv_toggle_pause(app: AppHandle, state: State<'_, MpvState>) -> Result<(), String> {
    with_core(&app, &state, |core| core.command(&["cycle", "pause"]))
}

#[tauri::command]
pub fn mpv_stop(app: AppHandle, state: State<'_, MpvState>) -> Result<(), String> {
    with_core(&app, &state, |core| core.command(&["stop"]))
}

#[tauri::command]
pub fn mpv_seek(
    app: AppHandle,
    state: State<'_, MpvState>,
    position: f64,
    mode: Option<String>,
) -> Result<(), String> {
    let seek_mode = mode.unwrap_or_else(|| "absolute".to_string());
    let pos_str = format!("{position:.3}");
    with_core(&app, &state, |core| {
        core.command(&["seek", &pos_str, &seek_mode])
    })
}

#[tauri::command]
pub fn mpv_frame_step(app: AppHandle, state: State<'_, MpvState>) -> Result<(), String> {
    with_core(&app, &state, |core| core.command(&["frame-step"]))
}

#[tauri::command]
pub fn mpv_frame_back_step(app: AppHandle, state: State<'_, MpvState>) -> Result<(), String> {
    with_core(&app, &state, |core| core.command(&["frame-back-step"]))
}

#[tauri::command]
pub fn mpv_set_volume(
    app: AppHandle,
    state: State<'_, MpvState>,
    volume: f64,
) -> Result<(), String> {
    let clamped = volume.clamp(0.0, 200.0);
    with_core(&app, &state, |core| core.set_prop_double("volume", clamped))
}

#[tauri::command]
pub fn mpv_set_mute(
    app: AppHandle,
    state: State<'_, MpvState>,
    mute: bool,
) -> Result<(), String> {
    with_core(&app, &state, |core| core.set_prop_flag("mute", mute))
}

#[tauri::command]
pub fn mpv_set_audio_track(
    app: AppHandle,
    state: State<'_, MpvState>,
    track_id: String,
) -> Result<(), String> {
    with_core(&app, &state, |core| core.set_prop_str("aid", &track_id))
}

#[tauri::command]
pub fn mpv_set_audio_delay(
    app: AppHandle,
    state: State<'_, MpvState>,
    delay_seconds: f64,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_double("audio-delay", delay_seconds)
    })
}

#[tauri::command]
pub fn mpv_set_audio_eq(
    app: AppHandle,
    state: State<'_, MpvState>,
    gains_db: Vec<f64>,
) -> Result<(), String> {
    let filter = build_audio_eq_filter(&gains_db);
    with_core(&app, &state, |core| {
        core.replace_labeled_filter("af", "vs_eq", filter.as_deref())
    })
}

#[tauri::command]
pub fn mpv_toggle_audio_normalize(
    app: AppHandle,
    state: State<'_, MpvState>,
    enabled: Option<bool>,
) -> Result<bool, String> {
    with_core(&app, &state, |core| {
        let next = enabled.unwrap_or(!core.normalize);
        let filter = if next {
            Some("lavfi=[dynaudnorm=f=150:g=15:p=0.95]")
        } else {
            None
        };
        core.replace_labeled_filter("af", "vs_norm", filter)?;
        core.normalize = next;
        Ok(next)
    })
}

#[tauri::command]
pub fn mpv_set_speed(
    app: AppHandle,
    state: State<'_, MpvState>,
    speed: f64,
) -> Result<(), String> {
    let clamped = speed.clamp(0.25, 4.0);
    with_core(&app, &state, |core| {
        let _ = core.set_prop_flag("audio-pitch-correction", true);
        core.set_prop_double("speed", clamped)
    })
}

#[tauri::command]
pub fn mpv_set_ab_loop(
    app: AppHandle,
    state: State<'_, MpvState>,
    action: String,
    value: Option<f64>,
) -> Result<(), String> {
    with_core(&app, &state, |core| match action.to_ascii_lowercase().as_str() {
        "a" => {
            let pos = value.or_else(|| {
                core.get_prop_str("time-pos")
                    .and_then(|s| s.parse::<f64>().ok())
            });
            if let Some(p) = pos {
                core.set_prop_double("ab-loop-a", p)?;
                core.ab_loop_a = Some(p);
            }
            Ok(())
        }
        "b" => {
            let pos = value.or_else(|| {
                core.get_prop_str("time-pos")
                    .and_then(|s| s.parse::<f64>().ok())
            });
            if let Some(p) = pos {
                core.set_prop_double("ab-loop-b", p)?;
                core.ab_loop_b = Some(p);
            }
            Ok(())
        }
        "clear" => {
            core.set_prop_str("ab-loop-a", "no")?;
            core.set_prop_str("ab-loop-b", "no")?;
            core.ab_loop_a = None;
            core.ab_loop_b = None;
            Ok(())
        }
        other => Err(format!("Unknown ab-loop action: {other}")),
    })
}

#[tauri::command]
pub fn mpv_set_loop_file(
    app: AppHandle,
    state: State<'_, MpvState>,
    loop_file: String,
) -> Result<(), String> {
    with_core(&app, &state, |core| core.set_prop_str("loop-file", &loop_file))
}

#[tauri::command]
pub fn mpv_set_sub_track(
    app: AppHandle,
    state: State<'_, MpvState>,
    track_id: String,
) -> Result<(), String> {
    with_core(&app, &state, |core| core.set_prop_str("sid", &track_id))
}

#[tauri::command]
pub fn mpv_set_secondary_sub_track(
    app: AppHandle,
    state: State<'_, MpvState>,
    track_id: String,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_str("secondary-sid", &track_id)
    })
}

#[tauri::command]
pub fn mpv_add_external_sub(
    app: AppHandle,
    state: State<'_, MpvState>,
    path: String,
    select: Option<bool>,
) -> Result<(), String> {
    let flags = if select.unwrap_or(true) {
        "select"
    } else {
        "auto"
    };
    with_core(&app, &state, |core| core.command(&["sub-add", &path, flags]))
}

#[tauri::command]
pub fn mpv_set_sub_delay(
    app: AppHandle,
    state: State<'_, MpvState>,
    delay_seconds: f64,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_double("sub-delay", delay_seconds)
    })
}

#[tauri::command]
pub fn mpv_set_sub_style(
    app: AppHandle,
    state: State<'_, MpvState>,
    style: SubStyleOptions,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        if let Some(size) = style.size {
            core.set_prop_double("sub-font-size", size.clamp(12.0, 120.0))?;
        }
        if let Some(font) = style.font.as_deref().filter(|s| !s.is_empty()) {
            core.set_prop_str("sub-font", font)?;
        }
        if let Some(color) = style.color.as_deref().filter(|s| !s.is_empty()) {
            core.set_prop_str("sub-color", color)?;
        }
        if let Some(back) = style.back_color.as_deref().filter(|s| !s.is_empty()) {
            core.set_prop_str("sub-back-color", back)?;
        }
        if let Some(bs) = style.border_size {
            core.set_prop_double("sub-border-size", bs.clamp(0.0, 10.0))?;
        }
        if let Some(bc) = style.border_color.as_deref().filter(|s| !s.is_empty()) {
            core.set_prop_str("sub-border-color", bc)?;
        }
        if let Some(pos) = style.pos {
            core.set_prop_i64("sub-pos", pos.clamp(0, 150))?;
        }
        if let Some(bold) = style.bold {
            core.set_prop_flag("sub-bold", bold)?;
        }
        Ok(())
    })
}

#[tauri::command]
pub fn mpv_set_sub_visibility(
    app: AppHandle,
    state: State<'_, MpvState>,
    visible: bool,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_flag("sub-visibility", visible)
    })
}

#[tauri::command]
pub fn mpv_set_aspect(
    app: AppHandle,
    state: State<'_, MpvState>,
    aspect: String,
) -> Result<(), String> {
    let val = normalize_aspect_arg(&aspect);
    with_core(&app, &state, |core| {
        core.set_prop_str("video-aspect-override", &val)
    })
}

#[tauri::command]
pub fn mpv_set_rotate(
    app: AppHandle,
    state: State<'_, MpvState>,
    degrees: i64,
) -> Result<(), String> {
    let normalized = ((degrees % 360) + 360) % 360;
    with_core(&app, &state, |core| {
        core.set_prop_i64("video-rotate", normalized)
    })
}

#[tauri::command]
pub fn mpv_set_flip(
    app: AppHandle,
    state: State<'_, MpvState>,
    horizontal: Option<bool>,
    vertical: Option<bool>,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        if let Some(h) = horizontal {
            core.replace_labeled_filter("vf", "vs_hflip", if h { Some("hflip") } else { None })?;
            core.hflip = h;
        }
        if let Some(v) = vertical {
            core.replace_labeled_filter("vf", "vs_vflip", if v { Some("vflip") } else { None })?;
            core.vflip = v;
        }
        Ok(())
    })
}

#[tauri::command]
pub fn mpv_set_zoom(
    app: AppHandle,
    state: State<'_, MpvState>,
    zoom: f64,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_double("video-zoom", zoom.clamp(-2.0, 4.0))
    })
}

#[tauri::command]
pub fn mpv_set_pan(
    app: AppHandle,
    state: State<'_, MpvState>,
    x: f64,
    y: f64,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_double("video-pan-x", x.clamp(-1.0, 1.0))?;
        core.set_prop_double("video-pan-y", y.clamp(-1.0, 1.0))
    })
}

#[tauri::command]
pub fn mpv_set_deinterlace(
    app: AppHandle,
    state: State<'_, MpvState>,
    mode: String,
) -> Result<(), String> {
    let val = match mode.to_ascii_lowercase().as_str() {
        "yes" | "on" | "true" => "yes",
        "auto" => "auto",
        _ => "no",
    };
    with_core(&app, &state, |core| core.set_prop_str("deinterlace", val))
}

#[tauri::command]
pub fn mpv_set_color_adjust(
    app: AppHandle,
    state: State<'_, MpvState>,
    options: ColorAdjustOptions,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        if let Some(v) = options.brightness {
            core.set_prop_i64("brightness", v.clamp(-100, 100))?;
        }
        if let Some(v) = options.contrast {
            core.set_prop_i64("contrast", v.clamp(-100, 100))?;
        }
        if let Some(v) = options.gamma {
            core.set_prop_i64("gamma", v.clamp(-100, 100))?;
        }
        if let Some(v) = options.saturation {
            core.set_prop_i64("saturation", v.clamp(-100, 100))?;
        }
        if let Some(v) = options.hue {
            core.set_prop_i64("hue", v.clamp(-100, 100))?;
        }
        Ok(())
    })
}

#[tauri::command]
pub fn mpv_set_sharpen(
    app: AppHandle,
    state: State<'_, MpvState>,
    amount: f64,
) -> Result<(), String> {
    with_core(&app, &state, |core| {
        core.set_prop_double("sharpen", amount.clamp(-2.0, 2.0))
    })
}

#[tauri::command]
pub fn mpv_set_denoise(
    app: AppHandle,
    state: State<'_, MpvState>,
    strength: f64,
) -> Result<(), String> {
    let clamped = strength.clamp(0.0, 10.0);
    with_core(&app, &state, |core| {
        if clamped < 0.05 {
            core.replace_labeled_filter("vf", "vs_denoise", None)
        } else {
            let luma = clamped;
            let chroma = clamped * 0.75;
            let f = format!("hqdn3d={luma:.2}:{chroma:.2}:{luma:.2}:{chroma:.2}");
            core.replace_labeled_filter("vf", "vs_denoise", Some(&f))
        }
    })
}

#[tauri::command]
pub fn mpv_screenshot(
    app: AppHandle,
    state: State<'_, MpvState>,
    path: Option<String>,
    mode: Option<String>,
) -> Result<String, String> {
    let flags = mode.unwrap_or_else(|| "subtitles".to_string());
    let target_path = if let Some(p) = path.filter(|s| !s.is_empty()) {
        p
    } else {
        let dir = app
            .path()
            .picture_dir()
            .or_else(|_| crate::system::get_base_dir(&app))
            .map_err(|e| e.to_string())?
            .join("ViveStream");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
        dir.join(format!("screenshot_{stamp}.png"))
            .to_string_lossy()
            .into_owned()
    };

    with_core(&app, &state, |core| {
        core.command(&["screenshot-to-file", &target_path, &flags])?;
        Ok(target_path)
    })
}

#[tauri::command]
pub fn mpv_get_tracks(
    app: AppHandle,
    state: State<'_, MpvState>,
) -> Result<Vec<MpvTrack>, String> {
    with_core(&app, &state, |core| {
        let count = core
            .get_prop_str("track-list/count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let mut tracks = Vec::with_capacity(count);
        for i in 0..count {
            let prefix = format!("track-list/{i}");
            let id = core
                .get_prop_str(&format!("{prefix}/id"))
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(i as i64 + 1);
            let track_type = core
                .get_prop_str(&format!("{prefix}/type"))
                .unwrap_or_default();
            tracks.push(MpvTrack {
                id,
                track_type,
                title: core.get_prop_str(&format!("{prefix}/title")),
                lang: core.get_prop_str(&format!("{prefix}/lang")),
                codec: core.get_prop_str(&format!("{prefix}/codec")),
                selected: core.get_prop_str(&format!("{prefix}/selected")).as_deref() == Some("yes"),
                default: core.get_prop_str(&format!("{prefix}/default")).as_deref() == Some("yes"),
                forced: core.get_prop_str(&format!("{prefix}/forced")).as_deref() == Some("yes"),
                external: core.get_prop_str(&format!("{prefix}/external")).as_deref() == Some("yes"),
                channels: core
                    .get_prop_str(&format!("{prefix}/demux-channel-count"))
                    .and_then(|s| s.parse().ok()),
                sample_rate: core
                    .get_prop_str(&format!("{prefix}/demux-samplerate"))
                    .and_then(|s| s.parse().ok()),
                width: core
                    .get_prop_str(&format!("{prefix}/demux-w"))
                    .and_then(|s| s.parse().ok()),
                height: core
                    .get_prop_str(&format!("{prefix}/demux-h"))
                    .and_then(|s| s.parse().ok()),
                fps: core
                    .get_prop_str(&format!("{prefix}/demux-fps"))
                    .and_then(|s| s.parse().ok()),
            });
        }
        Ok(tracks)
    })
}

#[tauri::command]
pub fn mpv_get_chapters(
    app: AppHandle,
    state: State<'_, MpvState>,
) -> Result<Vec<MpvChapter>, String> {
    with_core(&app, &state, |core| {
        let count = core
            .get_prop_str("chapter-list/count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let mut chapters = Vec::with_capacity(count);
        for i in 0..count {
            let prefix = format!("chapter-list/{i}");
            let title = core
                .get_prop_str(&format!("{prefix}/title"))
                .unwrap_or_else(|| format!("Chapter {}", i + 1));
            let time = core
                .get_prop_str(&format!("{prefix}/time"))
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            chapters.push(MpvChapter {
                index: i,
                title,
                time,
            });
        }
        Ok(chapters)
    })
}

#[tauri::command]
pub fn mpv_get_media_info(
    app: AppHandle,
    state: State<'_, MpvState>,
) -> Result<MpvMediaInfo, String> {
    with_core(&app, &state, |core| {
        let gamma = core.get_prop_str("video-params/gamma");
        let primaries = core.get_prop_str("video-params/primaries");
        let is_hdr = matches!(
            gamma.as_deref(),
            Some("pq") | Some("hlg") | Some("smpte2084") | Some("arib-std-b67")
        ) || matches!(primaries.as_deref(), Some("bt.2020"));

        Ok(MpvMediaInfo {
            path: core.get_prop_str("path"),
            media_title: core.get_prop_str("media-title"),
            file_format: core.get_prop_str("file-format"),
            file_size: core
                .get_prop_str("file-size")
                .and_then(|s| s.parse().ok()),
            duration: core
                .get_prop_str("duration")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0),
            video_codec: core.get_prop_str("video-codec"),
            audio_codec: core.get_prop_str("audio-codec-name"),
            hwdec_current: core.get_prop_str("hwdec-current"),
            width: core.get_prop_str("width").and_then(|s| s.parse().ok()),
            height: core.get_prop_str("height").and_then(|s| s.parse().ok()),
            fps: core
                .get_prop_str("container-fps")
                .or_else(|| core.get_prop_str("estimated-vf-fps"))
                .and_then(|s| s.parse().ok()),
            pixel_format: core.get_prop_str("video-params/pixelformat"),
            primaries,
            gamma,
            color_matrix: core.get_prop_str("video-params/colormatrix"),
            is_hdr,
            audio_channels: core
                .get_prop_str("audio-params/channel-count")
                .and_then(|s| s.parse().ok()),
            audio_sample_rate: core
                .get_prop_str("audio-params/samplerate")
                .and_then(|s| s.parse().ok()),
            video_bitrate: core
                .get_prop_str("video-bitrate")
                .and_then(|s| s.parse().ok()),
            audio_bitrate: core
                .get_prop_str("audio-bitrate")
                .and_then(|s| s.parse().ok()),
        })
    })
}

#[tauri::command]
pub fn mpv_set_wid(
    app: AppHandle,
    state: State<'_, MpvState>,
    wid: Option<i64>,
) -> Result<(), String> {
    if let Ok(mut pending) = state.pending_wid.lock() {
        *pending = wid;
    }
    // If core is already initialized, update wid directly
    let has_core = state.core.lock().map(|g| g.is_some()).unwrap_or(false);
    if has_core {
        with_core(&app, &state, |core| {
            if let Some(id) = wid {
                core.set_prop_i64("wid", id)?;
                state.wid_attached.store(true, Ordering::SeqCst);
            } else {
                core.set_prop_str("wid", "0")?;
                state.wid_attached.store(false, Ordering::SeqCst);
            }
            Ok(())
        })
    } else {
        state.wid_attached.store(wid.is_some(), Ordering::SeqCst);
        Ok(())
    }
}

#[tauri::command]
pub fn mpv_attach_main_surface(
    app: AppHandle,
    state: State<'_, MpvState>,
) -> Result<crate::mpv_surface::SurfaceAttachResult, String> {
    // Only allocate a native backing surface if libmpv is actually available
    if load_mpv_api(Some(&app)).is_err() {
        return Ok(crate::mpv_surface::SurfaceAttachResult {
            attached: false,
            wid: None,
            surface_mode: "libmpv-unavailable".to_string(),
            note: Some(
                "libmpv library not found; staying on HTMLVideoElement fallback.".to_string(),
            ),
        });
    }

    let result = crate::mpv_surface::attach_surface(&app)?;
    if let Some(wid) = result.wid {
        if let Ok(mut pending) = state.pending_wid.lock() {
            *pending = Some(wid);
        }
        state.wid_attached.store(true, Ordering::SeqCst);
        ensure_core_initialized(&app, &state)?;
        if let Ok(mut guard) = state.core.lock() {
            if let Some(core) = guard.as_mut() {
                let _ = core.set_prop_i64("wid", wid);
            }
        }
    }
    Ok(result)
}

#[tauri::command]
pub fn mpv_detach_main_surface(app: AppHandle, state: State<'_, MpvState>) {
    crate::mpv_surface::detach_surface(&app);
    state.wid_attached.store(false, Ordering::SeqCst);
}

#[tauri::command]
pub fn mpv_sync_surface_bounds(app: AppHandle) {
    crate::mpv_surface::sync_bounds(&app);
}

pub fn sync_mpv_surface_bounds(app: &AppHandle) {
    crate::mpv_surface::sync_bounds(app);
}

pub fn destroy_mpv_surface(app: &AppHandle) {
    crate::mpv_surface::destroy_surface(app);
}

/// Select the universal baseline `mpv-dev-x86_64-*.7z` release asset (avoiding `-v3` for CPU compatibility).
pub fn pick_mpv_dev_asset_url(release_json: &serde_json::Value) -> Option<(String, String)> {
    let assets = release_json.get("assets")?.as_array()?;
    let mut fallback: Option<(String, String)> = None;
    for asset in assets {
        let name = asset.get("name")?.as_str()?;
        let url = asset.get("browser_download_url")?.as_str()?;
        if !name.ends_with(".7z") || !name.starts_with("mpv-dev-x86_64-") {
            continue;
        }
        if !name.contains("-v3-") {
            return Some((name.to_string(), url.to_string()));
        }
        if fallback.is_none() {
            fallback = Some((name.to_string(), url.to_string()));
        }
    }
    fallback
}

#[cfg(target_os = "windows")]
fn find_7z_executable() -> Option<PathBuf> {
    for path in [
        r"C:\Program Files\7-Zip\7z.exe",
        r"C:\Program Files (x86)\7-Zip\7z.exe",
    ] {
        let p = PathBuf::from(path);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let winapp = PathBuf::from(local).join("Microsoft").join("WindowsApps").join("7z.exe");
        if winapp.exists() {
            return Some(winapp);
        }
    }
    // Check PATH via `where.exe`
    if let Ok(out) = std::process::Command::new("where.exe").arg("7z").output() {
        if out.status.success() {
            if let Some(first) = String::from_utf8_lossy(&out.stdout).lines().next() {
                let p = PathBuf::from(first.trim());
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Download and install `libmpv-2.dll` into ViveStream's bin folder on Windows.
/// On Linux, returns guidance for installing via the system package manager.
#[tauri::command]
pub async fn mpv_install_binary(app: AppHandle) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        return Err(
            "On Linux, install libmpv from your package manager: Arch (`sudo pacman -S mpv`), Ubuntu/Debian (`sudo apt install libmpv2`), or Fedora (`sudo dnf install mpv-libs`)."
                .to_string(),
        );
    }

    #[cfg(target_os = "windows")]
    {
        use std::io::{Cursor, Write};
        use std::os::windows::process::CommandExt;

        let bin_dir = crate::system::get_bin_dir(&app)?;
        std::fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
        let target_dll = bin_dir.join("libmpv-2.dll");
        if target_dll.exists() {
            return Ok(target_dll.to_string_lossy().into_owned());
        }

        let emit_progress = |pct: f64, downloaded_mb: f64, total_mb: f64, msg: &str, status: &str| {
            let _ = app.emit(
                "update-progress",
                crate::models::UpdateProgressEvent {
                    target: "libmpv".to_string(),
                    percentage: pct,
                    downloaded_mb,
                    total_mb,
                    message: msg.to_string(),
                    status: status.to_string(),
                },
            );
        };

        let client = reqwest::Client::builder()
            .user_agent("ViveStream-Next/6.1.0")
            .build()
            .map_err(|e| e.to_string())?;

        // 1. Prefer pre-repacked libmpv-win64.zip from ViveStream-Next-Engines (pure Rust zip extract, no 7z needed)
        emit_progress(5.0, 0.0, 0.0, "Checking ViveStream-Next-Engines for libmpv...", "downloading");
        let engine_urls = [
            "https://github.com/Vivestream-Next/ViveStream-Next-Engines/releases/latest/download/libmpv-win64.zip",
            "https://github.com/rootlocalghost/ViveStream-Next-Engines/releases/latest/download/libmpv-win64.zip",
        ];
        for url in engine_urls {
            if let Ok(mut resp) = client.get(url).send().await {
                if resp.status().is_success() {
                    let total_bytes = resp.content_length().unwrap_or(0);
                    let total_mb = total_bytes as f64 / (1024.0 * 1024.0);
                    let mut buf = Vec::with_capacity(total_bytes.min(80 * 1024 * 1024) as usize);
                    while let Ok(Some(chunk)) = resp.chunk().await {
                        buf.extend_from_slice(&chunk);
                        if total_bytes > 0 {
                            let pct = 10.0 + (buf.len() as f64 / total_bytes as f64) * 75.0;
                            emit_progress(
                                pct,
                                buf.len() as f64 / (1024.0 * 1024.0),
                                total_mb,
                                "Downloading libmpv-win64.zip...",
                                "downloading",
                            );
                        }
                    }
                    emit_progress(88.0, total_mb, total_mb, "Extracting libmpv-2.dll...", "extracting");
                    if let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(buf)) {
                        for i in 0..archive.len() {
                            if let Ok(mut entry) = archive.by_index(i) {
                                let fname = entry
                                    .enclosed_name()
                                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                                    .unwrap_or_default();
                                if fname.eq_ignore_ascii_case("libmpv-2.dll") {
                                    let mut out = std::fs::File::create(&target_dll).map_err(|e| e.to_string())?;
                                    std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                                    emit_progress(100.0, total_mb, total_mb, "libmpv-2.dll installed!", "done");
                                    return Ok(target_dll.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback: fetch upstream mpv-dev-x86_64-*.7z directly (requires 7z.exe)
        let seven_z = find_7z_executable().ok_or_else(|| {
            "7-Zip / NanaZip (7z.exe) is required to auto-extract libmpv-2.dll until libmpv-win64.zip is published in ViveStream-Next-Engines."
                .to_string()
        })?;

        emit_progress(5.0, 0.0, 0.0, "Finding latest upstream libmpv Windows build...", "downloading");

        let apis = [
            "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest",
            "https://api.github.com/repos/zhongfly/mpv-winbuild/releases/latest",
        ];
        let mut chosen: Option<(String, String)> = None;
        for api_url in apis {
            if let Ok(resp) = client.get(api_url).send().await {
                if resp.status().is_success() {
                    if let Ok(json) = resp.json::<serde_json::Value>().await {
                        if let Some(pair) = pick_mpv_dev_asset_url(&json) {
                            chosen = Some(pair);
                            break;
                        }
                    }
                }
            }
        }
        let (asset_name, download_url) =
            chosen.ok_or("Could not find a suitable mpv-dev-x86_64-*.7z release asset.")?;

        emit_progress(10.0, 0.0, 0.0, &format!("Downloading {asset_name}..."), "downloading");

        let mut resp = client
            .get(&download_url)
            .send()
            .await
            .map_err(|e| format!("Download failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Download HTTP error: {}", resp.status()));
        }
        let total_bytes = resp.content_length().unwrap_or(0);
        let total_mb = total_bytes as f64 / (1024.0 * 1024.0);
        let tmp_dir = std::env::temp_dir().join(format!("vs_libmpv_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
        let archive_path = tmp_dir.join(&asset_name);
        let mut out_file = std::fs::File::create(&archive_path).map_err(|e| e.to_string())?;
        let mut downloaded: u64 = 0;

        while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
            out_file.write_all(&chunk).map_err(|e| e.to_string())?;
            downloaded += chunk.len() as u64;
            if total_bytes > 0 {
                let pct = 10.0 + (downloaded as f64 / total_bytes as f64) * 75.0;
                emit_progress(
                    pct,
                    downloaded as f64 / (1024.0 * 1024.0),
                    total_mb,
                    &format!("Downloading {asset_name}..."),
                    "downloading",
                );
            }
        }
        drop(out_file);

        emit_progress(88.0, total_mb, total_mb, "Extracting libmpv-2.dll...", "extracting");

        let extract_out = std::process::Command::new(&seven_z)
            .args([
                "e",
                &archive_path.to_string_lossy(),
                &format!("-o{}", bin_dir.to_string_lossy()),
                "libmpv-2.dll",
                "-y",
            ])
            .creation_flags(0x08000000)
            .output()
            .map_err(|e| format!("Failed to invoke 7z: {e}"))?;

        let _ = std::fs::remove_dir_all(&tmp_dir);

        if !extract_out.status.success() || !target_dll.exists() {
            return Err(format!(
                "Extraction failed: {}",
                String::from_utf8_lossy(&extract_out.stderr)
            ));
        }

        emit_progress(100.0, total_mb, total_mb, "libmpv-2.dll installed!", "done");
        Ok(target_dll.to_string_lossy().into_owned())
    }
}

/// Optional test hook: when `VIVESTREAM_TEST_STATUS_FILE` is set in the environment,
/// write a JSON snapshot of playback status for automated E2E verification.
#[tauri::command]
pub fn mpv_write_test_status(payload: serde_json::Value) -> Result<(), String> {
    if let Ok(path) = std::env::var("VIVESTREAM_TEST_STATUS_FILE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            let content = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
            std::fs::write(trimmed, content).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pick_mpv_dev_asset_url_prefers_baseline_x64() {
        let json = serde_json::json!({
            "assets": [
                {
                    "name": "mpv-dev-x86_64-v3-20261210.7z",
                    "browser_download_url": "https://example.com/v3.7z"
                },
                {
                    "name": "mpv-dev-x86_64-20261210.7z",
                    "browser_download_url": "https://example.com/base.7z"
                }
            ]
        });
        assert_eq!(
            pick_mpv_dev_asset_url(&json),
            Some((
                "mpv-dev-x86_64-20261210.7z".to_string(),
                "https://example.com/base.7z".to_string()
            ))
        );
    }

    #[test]
    fn test_build_audio_eq_filter() {
        assert_eq!(build_audio_eq_filter(&[0.0, 0.0, 0.0]), None);
        let f = build_audio_eq_filter(&[6.0, 0.0, -3.5]).unwrap();
        assert!(f.starts_with("lavfi=["));
        assert!(f.contains("equalizer=f=31:width_type=o:width=1:g=6.00"));
        assert!(f.contains("equalizer=f=125:width_type=o:width=1:g=-3.50"));
        assert!(!f.contains("f=62"));
    }

    #[test]
    fn test_normalize_aspect_arg() {
        assert_eq!(normalize_aspect_arg("auto"), "-1");
        assert_eq!(normalize_aspect_arg(""), "-1");
        assert_eq!(normalize_aspect_arg("16:9"), "16:9");
        assert_eq!(normalize_aspect_arg("21:9"), "21:9");
    }
}
