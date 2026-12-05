//! NVIDIA DLSS Super Resolution and DLSS Frame Generation through NVIDIA
//! Streamline for `nova-host` (`NVRT_RENDERER=nova`), loaded at run time from
//! a folder of the user's; both off by default.
//!
//! - `NVRT_DLSS=1`: the title's FidelityFX upscaling (`ffxDispatch`, served by
//!   `nvrt_hle::modules::fidelityfx`) is done by DLSS instead, from the same
//!   colour, depth, motion vectors, exposure and reactive mask into the same
//!   output, at the same place of the title's `NovaList`.
//! - `NVRT_FRAMEGEN=1`: DLSS Frame Generation (2x..6x) on our present. The
//!   host direct queue and the swap chain are made through Streamline's
//!   proxies; every present tags the depth and motion vectors of the last
//!   upscaling submitted before it, with constants made from it, and sends
//!   the latency markers Frame Generation needs (Reflex on while it is).
//! - `NVRT_STREAMLINE_DIR`: the folder of `sl.interposer.dll`, its plugins
//!   and NGX's DLLs (default [`DEFAULT_DIR`]).
//!
//! Anything missing (the folder, a signature, a feature on this GPU, the
//! device hand-over) leaves the title's own upscaling and our plain present
//! as they were, with a warning in the log.
//!
//! Streamline is used with manual hooking: nothing of D3D12 or DXGI is
//! hooked globally; only the objects handed to `slUpgradeInterface` are
//! proxies (the device that makes the direct queue, the factory that makes
//! the swap chain, and what they make).

#![allow(clippy::not_unsafe_ptr_arg_deref)]

pub(crate) mod abi;
pub mod plan;

pub use plan::Mode;

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{FreeLibrary, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Interface, PCSTR, PCWSTR};

/// Where `sl.interposer.dll` is looked for without `NVRT_STREAMLINE_DIR`.
pub const DEFAULT_DIR: &str = r"C:\dev\sdk\streamline-sdk-v2.14.16\bin\x64";
const INTERPOSER: &str = "sl.interposer.dll";
/// The project id NGX is given (engine "custom", no NVIDIA application id).
const PROJECT_ID: &CStr = c"6f0d7b2e-3a41-4c1e-9b57-2d8e4f1a9c30";
const ENGINE_VERSION: &CStr = c"Nova 0.1";
/// The viewport of the upscaling; frame generation wants 0.
const VIEWPORT_DLSS: u32 = 1;
const VIEWPORT_FG: u32 = 0;

const COPY_DEST: u32 = D3D12_RESOURCE_STATE_COPY_DEST.0 as u32;
const OUT_OF_VRAM: i32 = abi::RESULT_WARN_OUT_OF_VRAM;

/// What the user asked for, read from the environment once.
#[derive(Clone, Debug)]
pub struct Asked {
    pub dlss: bool,
    pub framegen: bool,
    pub mode: Mode,
    pub preset: u32,
    pub dir: PathBuf,
    /// `NVRT_DLSS_JITTER` and `NVRT_DLSS_MV`: sign or scale fixes.
    pub jitter: [f32; 2],
    pub mvec: [f32; 2],
    /// `NVRT_DLSS_REACTIVE=0`: the reactive mask is not given to DLSS.
    pub reactive: bool,
    /// `NVRT_STREAMLINE_LOG=<folder>`: Streamline's own log there, verbose.
    pub log_dir: Option<PathBuf>,
    /// `NVRT_FRAMEGEN_HUDLESS=0`: with frame generation, no colour without the
    /// interface is copied or tagged where the title draws its interface into
    /// the frame (Series X).
    pub hudless: bool,
    /// `NVRT_STREAMLINE_PRESENT=1`: with DLSS and no frame generation, our
    /// swap chain is Streamline's proxy of it so Streamline sees the presents.
    pub present_hook: bool,
    /// The Series S profile (`NVRT_MENU_CONSOLE=series-s`).
    pub series_s: bool,
}

impl Asked {
    /// The switches; an unknown mode or preset name is an error.
    pub fn from_env() -> Result<Self, String> {
        let var = |name: &str| std::env::var(name).ok();
        let on = |name: &str| var(name).is_some_and(|v| v.trim() == "1");
        let framegen = on("NVRT_FRAMEGEN");
        let dlss = on("NVRT_DLSS");
        let mode = match var("NVRT_DLSS_MODE") {
            Some(name) => Mode::from_name(&name).ok_or_else(|| {
                format!("NVRT_DLSS_MODE={name}: not one of dlaa, quality, balanced, performance, ultraperformance")
            })?,
            None if framegen && !dlss => Mode::Dlaa,
            None => Mode::Quality,
        };
        let preset = match var("NVRT_DLSS_PRESET") {
            Some(name) => plan::preset(&name)
                .ok_or_else(|| format!("NVRT_DLSS_PRESET={name}: not one of default, auto, e, f, j, k, l, m"))?,
            None => 0,
        };
        Ok(Asked {
            dlss,
            framegen,
            mode,
            preset,
            dir: var("NVRT_STREAMLINE_DIR").map_or_else(|| PathBuf::from(DEFAULT_DIR), PathBuf::from),
            jitter: plan::pair(var("NVRT_DLSS_JITTER").as_deref()),
            mvec: plan::pair(var("NVRT_DLSS_MV").as_deref()),
            reactive: var("NVRT_DLSS_REACTIVE").is_none_or(|v| v.trim() != "0"),
            log_dir: var("NVRT_STREAMLINE_LOG").filter(|v| !v.trim().is_empty() && v.trim() != "0").map(PathBuf::from),
            hudless: var("NVRT_FRAMEGEN_HUDLESS").is_none_or(|v| v.trim() != "0"),
            present_hook: on("NVRT_STREAMLINE_PRESENT"),
            series_s: var("NVRT_MENU_CONSOLE").is_some_and(|c| c.trim() == "series-s"),
        })
    }

    pub fn any(&self) -> bool {
        self.dlss || self.framegen
    }

    /// Fits the mode to the console (`Mode::on_console`: on Series S, quality
    /// for DLAA); returns true if changed.
    pub fn fit_console(&mut self) -> bool {
        let mode = self.mode.on_console(self.series_s);
        if mode == self.mode {
            return false;
        }
        tracing::warn!(
            target: "nova",
            asked = self.mode.name(),
            mode = mode.name(),
            "Streamline: Series S keeps the scene at quality instead of DLAA"
        );
        self.mode = mode;
        true
    }
}

/// What [`init`] made available.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Available {
    pub dlss: bool,
    pub framegen: bool,
}

/// One upscaling the title asked for: a FidelityFX `ffxDispatch` of an
/// upscale (`nvrt_hle::modules::fidelityfx` reads it).
#[derive(Clone, Copy, Debug)]
pub struct Upscale {
    /// The FidelityFX context.
    pub context: u64,
    /// The title's command list (`nova_d3d12x::object::This`).
    pub list: *const c_void,
    /// Colour, depth, motion vectors, exposure, reactive mask, transparency
    /// and composition mask, output: the title's resource (null if none) and
    /// the FidelityFX state it is in.
    pub resources: [(*const c_void, u32); 7],
    pub camera: plan::Camera,
    pub pre_exposure: f32,
    pub frame_ms: f32,
    pub view_space_to_meters: f32,
}

// SAFETY: pointers to title objects that live until the list has run.
unsafe impl Send for Upscale {}

pub const COLOUR: usize = 0;
pub const DEPTH: usize = 1;
pub const MOTION: usize = 2;
pub const EXPOSURE: usize = 3;
pub const REACTIVE: usize = 4;
pub const OUTPUT: usize = 6;

macro_rules! once {
    ($level:ident, $($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::$level!(target: "nova", $($arg)*));
    }};
}

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: this owns the reference LoadLibraryExW took.
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

// SAFETY: a Win32 module handle.
unsafe impl Send for Library {}
// SAFETY: as above.
unsafe impl Sync for Library {}

/// The library's exported functions.
struct Sl {
    _library: Library,
    init: abi::SlInit,
    is_feature_supported: abi::SlIsFeatureSupported,
    evaluate_feature: abi::SlEvaluateFeature,
    free_resources: abi::SlFreeResources,
    set_tag_for_frame: abi::SlSetTagForFrame,
    get_feature_requirements: abi::SlGetFeatureRequirements,
    get_feature_version: abi::SlGetFeatureVersion,
    upgrade_interface: abi::SlUpgradeInterface,
    set_constants: abi::SlSetConstants,
    get_native_interface: abi::SlGetNativeInterface,
    get_feature_function: abi::SlGetFeatureFunction,
    get_new_frame_token: abi::SlGetNewFrameToken,
    set_d3d_device: abi::SlSetD3DDevice,
    #[allow(dead_code)]
    shutdown: abi::SlShutdown,
}

static SL: OnceLock<Sl> = OnceLock::new();

/// What is on once the library is in: the switches and the features found.
struct Plan {
    asked: Asked,
    dlss: bool,
    framegen: bool,
}

static PLAN: OnceLock<Plan> = OnceLock::new();

/// The per-feature functions, once the device is set.
#[derive(Default)]
struct Functions {
    dlss_optimal: Option<abi::SlDlssGetOptimalSettings>,
    dlss_set_options: Option<abi::SlDlssSetOptions>,
    dlssg_set_options: Option<abi::SlDlssgSetOptions>,
    dlssg_get_state: Option<abi::SlDlssgGetState>,
    reflex_set_options: Option<abi::SlReflexSetOptions>,
    pcl_set_marker: Option<abi::SlPclSetMarker>,
}

static FUNCTIONS: OnceLock<Functions> = OnceLock::new();
static DLSS_READY: AtomicBool = AtomicBool::new(false);
static FG_READY: AtomicBool = AtomicBool::new(false);

/// Streamline's proxies kept for frame generation: the device that made the
/// direct queue and the queue the swap chain is made on.
struct Proxies {
    _device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Proxies {}
// SAFETY: as above.
unsafe impl Sync for Proxies {}

static PROXIES: OnceLock<Proxies> = OnceLock::new();
/// Our present goes through Streamline's swap chain.
static SWAP_CHAIN_PROXIED: AtomicBool = AtomicBool::new(false);
/// Our swap chain is Streamline's proxy of it ([`present_hooked`]).
static PRESENT_HOOKED: AtomicBool = AtomicBool::new(false);
/// Back buffer count of the active swap chain (read in [`swap_chain_made`]).
static BACK_BUFFERS: AtomicU32 = AtomicU32::new(3);

/// Library calls that are not thread safe, and what the upscaling keeps
/// between frames, one caller at a time.
struct Calls {
    optimal: Vec<([u32; 2], u32, Option<[[u32; 2]; 3]>)>,
    last: Option<(u32, [u32; 2], [u32; 2])>,
    framegen_on: bool,
    framegen_times: u32,
    simulating: Option<u32>,
    reflex_on: bool,
}

static CALLS: Mutex<Calls> = Mutex::new(Calls {
    optimal: Vec::new(),
    last: None,
    framegen_on: false,
    framegen_times: 0,
    simulating: None,
    reflex_on: false,
});

fn calls() -> std::sync::MutexGuard<'static, Calls> {
    CALLS.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// Counters since the last status line, and totals.
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static EVALUATED_ALL: AtomicU64 = AtomicU64::new(0);
static OVER_BUDGET: AtomicU64 = AtomicU64::new(0);
static OVER_BUDGET_ALL: AtomicU64 = AtomicU64::new(0);
static FG_ON: AtomicU64 = AtomicU64::new(0);
static FG_OFF: AtomicU64 = AtomicU64::new(0);
static FG_SHOWN: AtomicU64 = AtomicU64::new(0);
static FG_STATUS: AtomicU32 = AtomicU32::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

static NGX_FAILED: AtomicU64 = AtomicU64::new(0);
static DLSS_GIVEN_UP: AtomicBool = AtomicBool::new(false);
const NGX_FAILED_ENOUGH: u64 = 90;

/// The last frame DLSS upscaled: mode, render size, output size, preset, time.
static LAST_UPSCALE: Mutex<Option<(u32, [u32; 2], [u32; 2], u32, std::time::Instant)>> = Mutex::new(None);

fn dlss_failing(failed: u64, evaluated: u64) -> bool {
    failed >= NGX_FAILED_ENOUGH && failed * 10 >= evaluated * 9
}

fn ngx_evaluate_failed(text: &str) {
    let failed = NGX_FAILED.fetch_add(1, Relaxed) + 1;
    if !DLSS_GIVEN_UP.load(Relaxed)
        && dlss_failing(failed, EVALUATED_ALL.load(Relaxed))
        && !DLSS_GIVEN_UP.swap(true, Relaxed)
    {
        tracing::error!(
            target: "nova",
            failed,
            evaluated = EVALUATED_ALL.load(Relaxed),
            last = text,
            "DLSS: the driver refused nearly every upscaling; DLSS and frame generation are off for this run"
        );
        FG_WANTED.store(0, Relaxed);
    }
}

/// Loads Streamline from `asked.dir` and asks for what `asked` names; call
/// once, before the host device is made and before the title's imports are
/// bound. Fails soft: what is not there is logged and left off.
pub fn init(asked: &Asked) -> Available {
    if !asked.any() {
        return Available::default();
    }
    match load_and_init(asked) {
        Ok(available) => available,
        Err(why) => {
            tracing::warn!(
                target: "nova",
                folder = %asked.dir.display(),
                "Streamline: {why}; DLSS and frame generation stay off"
            );
            Available::default()
        }
    }
}

fn load_and_init(asked: &Asked) -> Result<Available, String> {
    let path = std::path::absolute(asked.dir.join(INTERPOSER)).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err(format!("no {INTERPOSER} in that folder (NVRT_STREAMLINE_DIR)"));
    }
    verify_signature(&path)?;
    let sl = load(&path)?;
    let sl = SL.get_or_init(|| sl);
    let dir_wide: Vec<u16> = wide(&asked.dir);
    let paths = [dir_wide.as_ptr()];
    let log_wide = asked.log_dir.as_deref().map(wide);
    let mut features = Vec::new();
    if asked.dlss {
        features.push(abi::FEATURE_DLSS);
    }
    if asked.framegen {
        features.extend([abi::FEATURE_DLSS_G, abi::FEATURE_REFLEX, abi::FEATURE_PCL]);
    }
    let preferences = abi::Preferences {
        base: abi::BaseStructure::new(abi::PREFERENCES, 1),
        show_console: false,
        log_level: if asked.log_dir.is_some() { abi::LOG_VERBOSE } else { abi::LOG_DEFAULT },
        paths_to_plugins: paths.as_ptr(),
        num_paths_to_plugins: 1,
        path_to_logs_and_data: log_wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
        allocate_callback: std::ptr::null(),
        release_callback: std::ptr::null(),
        log_message_callback: Some(log_message),
        flags: abi::DISABLE_CL_STATE_TRACKING
            | abi::DISABLE_DEBUG_TEXT
            | abi::USE_MANUAL_HOOKING
            | abi::USE_DXGI_FACTORY_PROXY
            | abi::USE_FRAME_BASED_RESOURCE_TAGGING,
        features_to_load: features.as_ptr(),
        num_features_to_load: features.len() as u32,
        application_id: 0,
        engine: abi::ENGINE_CUSTOM,
        engine_version: ENGINE_VERSION.as_ptr(),
        project_id: PROJECT_ID.as_ptr(),
        render_api: abi::RENDER_API_D3D12,
    };
    // SAFETY: a filled preferences structure; the library copies what it keeps.
    let code = unsafe { (sl.init)(&preferences, abi::SDK_VERSION) };
    if code != 0 {
        return Err(format!("slInit failed: {} ({code})", abi::result_name(code)));
    }
    let adapter = default_adapter();
    let luid = adapter.as_ref().map(|a| a.1);
    let supported = |feature: u32| -> Result<(), Option<i32>> {
        let Some(luid) = luid else { return Err(None) };
        let info = abi::AdapterInfo {
            base: abi::BaseStructure::new(abi::ADAPTER_INFO, 1),
            device_luid: std::ptr::from_ref(&luid).cast(),
            device_luid_size: size_of_val(&luid) as u32,
            vk_physical_device: std::ptr::null_mut(),
        };
        // SAFETY: an adapter description that lives through the call.
        let code = unsafe { (sl.is_feature_supported)(feature, &info) };
        if code == abi::RESULT_OK { Ok(()) } else { Err(Some(code)) }
    };
    let dlss = asked.dlss && report("DLSS Super Resolution", abi::FEATURE_DLSS, supported(abi::FEATURE_DLSS), sl).is_ok();
    let framegen = asked.framegen
        && report("DLSS Frame Generation", abi::FEATURE_DLSS_G, supported(abi::FEATURE_DLSS_G), sl).is_ok()
        && report("Reflex", abi::FEATURE_REFLEX, supported(abi::FEATURE_REFLEX), sl).is_ok();
    tracing::info!(
        target: "nova",
        library = %path.display(),
        sdk = "2.14.16",
        adapter = adapter.as_ref().map_or("?", |a| a.0.as_str()),
        dlss,
        framegen,
        mode = asked.mode.name(),
        preset = plan::preset_name(asked.preset),
        "Streamline loaded (manual hooking, no downloads)"
    );
    let _ = PLAN.set(Plan { asked: asked.clone(), dlss, framegen });
    Ok(Available { dlss, framegen })
}

fn report(name: &str, feature: u32, supported: Result<(), Option<i32>>, sl: &Sl) -> Result<(), Option<i32>> {
    // SAFETY: plain data; pointers null, counts zero.
    let mut requirements: abi::FeatureRequirements = unsafe { std::mem::zeroed() };
    requirements.base = abi::BaseStructure::new(abi::FEATURE_REQUIREMENTS, 2);
    // SAFETY: a structure to fill.
    let asked = unsafe { (sl.get_feature_requirements)(feature, &mut requirements) };
    let needs = (asked == 0).then(|| {
        format!(
            "OS {} (needs {}), driver {} (needs {}){}{}",
            requirements.os_version_detected,
            requirements.os_version_required,
            requirements.driver_version_detected,
            requirements.driver_version_required,
            if requirements.flags & abi::REQUIRES_HARDWARE_SCHEDULING != 0 { ", hardware GPU scheduling" } else { "" },
            if requirements.flags & abi::REQUIRES_VSYNC_OFF != 0 { ", v-sync off" } else { "" },
        )
    });
    match supported {
        Ok(()) => {
            tracing::info!(target: "nova", requirements = needs.as_deref().unwrap_or("?"), "Streamline: {name} is supported on this GPU");
            Ok(())
        }
        Err(code) => {
            let why = match code {
                Some(c) => format!("{} ({c})", abi::result_name(c)),
                None => "no adapter".into(),
            };
            tracing::warn!(target: "nova", requirements = needs.as_deref().unwrap_or("?"), "Streamline: {name} is not supported here: {why}");
            Err(code)
        }
    }
}

unsafe extern "C" fn log_message(kind: u32, message: *const c_char) {
    if message.is_null() {
        return;
    }
    // SAFETY: a NUL-terminated message for the call.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    let text = text.trim_end();
    let noise = text.contains("since it is was not requested by the host");
    match kind {
        abi::LOG_ERROR => {
            tracing::error!(target: "streamline", "{text}");
            if text.contains("NGX evaluate feature failed") {
                ngx_evaluate_failed(text);
            }
        }
        abi::LOG_WARN if !noise => tracing::warn!(target: "streamline", "{text}"),
        _ => tracing::debug!(target: "streamline", "{text}"),
    }
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Picks the same hardware adapter `present::Gpu::new` selects (largest
/// dedicated video memory, non-software).
fn default_adapter() -> Option<(String, LUID)> {
    // SAFETY: plain DXGI queries.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let mut best: Option<(String, LUID, usize)> = None;
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();
            if best.as_ref().is_none_or(|b| desc.DedicatedVideoMemory > b.2) {
                best = Some((name, desc.AdapterLuid, desc.DedicatedVideoMemory));
            }
        }
        best.map(|(name, luid, _)| (name, luid))
    }
}

/// Verifies the Authenticode signature of `path` offline via `wintrust.dll`.
fn verify_signature(path: &Path) -> Result<(), String> {
    #[repr(C)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *mut c_void,
    }
    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WinTrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *mut u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }
    const _: () = assert!(size_of::<WinTrustFileInfo>() == 32);
    const _: () = assert!(size_of::<WinTrustData>() == 88);

    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_REVOCATION_CHECK_NONE: u32 = 0x10;
    const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x1000;

    let dll = wide(Path::new("wintrust.dll"));
    // SAFETY: loads the system wintrust.dll from System32 only.
    let module = unsafe { LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|e| format!("could not load wintrust.dll: {e}"))?;
    let _guard = Library(module);
    type WinVerifyTrustFn = unsafe extern "system" fn(*mut c_void, *mut windows::core::GUID, *mut c_void) -> i32;
    // SAFETY: standard Win32 export in wintrust.dll.
    let f = unsafe { GetProcAddress(module, PCSTR(c"WinVerifyTrust".as_ptr().cast())) }
        .ok_or_else(|| "wintrust.dll has no WinVerifyTrust".to_string())?;
    // SAFETY: WinVerifyTrust matches WinVerifyTrustFn.
    let win_verify_trust: WinVerifyTrustFn = unsafe { std::mem::transmute(f) };

    let file = wide(path);
    let mut info = WinTrustFileInfo {
        cb_struct: size_of::<WinTrustFileInfo>() as u32,
        pcwsz_file_path: file.as_ptr(),
        h_file: std::ptr::null_mut(),
        pg_known_subject: std::ptr::null_mut(),
    };
    let mut data = WinTrustData {
        cb_struct: size_of::<WinTrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null_mut(),
        dw_prov_flags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };
    let mut action = windows::core::GUID::from_values(0x00AA_C56B, 0xCD44, 0x11d0, [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE]);
    // SAFETY: filled structures that live through both calls.
    let code = unsafe { win_verify_trust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    data.dw_state_action = WTD_STATEACTION_CLOSE;
    // SAFETY: closes the state the first call opened.
    let _ = unsafe { win_verify_trust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("{} is not validly signed ({:#x})", path.display(), code as u32))
    }
}

fn load(path: &Path) -> Result<Sl, String> {
    let file = wide(path);
    // Its own folder and System32 only, never the current folder.
    // SAFETY: a NUL-terminated full path.
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(file.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map_err(|e| format!("{INTERPOSER} did not load ({e})"))?;
    let library = Library(module);
    let find = |name: &CStr| -> Result<*const c_void, String> {
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, PCSTR(name.as_ptr().cast())) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("{INTERPOSER} has no {}", name.to_string_lossy()))
    };
    macro_rules! get {
        ($name:literal, $t:ty) => {
            // SAFETY: the export of that name has the header's signature.
            unsafe { std::mem::transmute::<*const c_void, $t>(find($name)?) }
        };
    }
    Ok(Sl {
        init: get!(c"slInit", abi::SlInit),
        is_feature_supported: get!(c"slIsFeatureSupported", abi::SlIsFeatureSupported),
        evaluate_feature: get!(c"slEvaluateFeature", abi::SlEvaluateFeature),
        free_resources: get!(c"slFreeResources", abi::SlFreeResources),
        set_tag_for_frame: get!(c"slSetTagForFrame", abi::SlSetTagForFrame),
        get_feature_requirements: get!(c"slGetFeatureRequirements", abi::SlGetFeatureRequirements),
        get_feature_version: get!(c"slGetFeatureVersion", abi::SlGetFeatureVersion),
        upgrade_interface: get!(c"slUpgradeInterface", abi::SlUpgradeInterface),
        set_constants: get!(c"slSetConstants", abi::SlSetConstants),
        get_native_interface: get!(c"slGetNativeInterface", abi::SlGetNativeInterface),
        get_feature_function: get!(c"slGetFeatureFunction", abi::SlGetFeatureFunction),
        get_new_frame_token: get!(c"slGetNewFrameToken", abi::SlGetNewFrameToken),
        set_d3d_device: get!(c"slSetD3DDevice", abi::SlSetD3DDevice),
        shutdown: get!(c"slShutdown", abi::SlShutdown),
        _library: library,
    })
}

/// Whether the title's FidelityFX calls are to be interposed (DLSS or frame
/// generation is on).
pub fn serving() -> bool {
    PLAN.get().is_some_and(|p| p.dlss || p.framegen)
}

/// Whether DLSS is taking the title's upscale dispatches.
pub fn upscaling() -> bool {
    PLAN.get().is_some_and(|p| p.dlss) && !DLSS_GIVEN_UP.load(Relaxed)
}

/// Whether DLSS Frame Generation is ready, proxied on the swap chain, and wanted.
pub fn framegen_active() -> bool {
    FG_READY.load(Acquire) && SWAP_CHAIN_PROXIED.load(Acquire) && framegen_wanted() != 0
}

/// Whether draws are watched for capturing the HUD-less colour buffer.
#[inline]
pub fn hudless_wanted() -> bool {
    HUDLESS_WANTED.load(Relaxed)
}

static HUDLESS_WANTED: AtomicBool = AtomicBool::new(false);

/// What DLSS upscaled in the last two seconds: mode name, render size, output
/// size, and preset letter (`None` for default).
pub fn upscaled_lately() -> Option<(&'static str, [u32; 2], [u32; 2], Option<char>)> {
    let last = *lock(&LAST_UPSCALE);
    let (mode, render, output, preset, at) = last?;
    (at.elapsed() < std::time::Duration::from_secs(2)).then(|| {
        let letter = (preset > 0 && preset <= 26).then(|| char::from(b'A' + (preset - 1) as u8));
        (plan::sl_mode_name(mode), render, output, letter)
    })
}

/// Hands the newly created host `ID3D12Device` to Streamline (`slSetD3DDevice`)
/// and fetches the per-feature functions. Call before [`proxied_queue`].
pub fn device_made(device: &ID3D12Device) {
    let (Some(plan), Some(sl)) = (PLAN.get(), SL.get()) else { return };
    // SAFETY: the native device.
    let code = unsafe { (sl.set_d3d_device)(device.as_raw()) };
    if code != 0 {
        tracing::warn!(
            target: "nova",
            "Streamline: slSetD3DDevice failed: {} ({code}); DLSS and frame generation stay off",
            abi::result_name(code)
        );
        return;
    }
    let function = |feature: u32, name: &CStr| -> Option<*mut c_void> {
        let mut f = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name and an out pointer.
        let code = unsafe { (sl.get_feature_function)(feature, name.as_ptr(), &mut f) };
        if code != 0 || f.is_null() {
            tracing::warn!(
                target: "nova",
                "Streamline: no {} ({}, {code})",
                name.to_string_lossy(),
                abi::result_name(code)
            );
            return None;
        }
        Some(f)
    };
    macro_rules! f {
        ($feature:expr, $name:literal, $t:ty) => {
            // SAFETY: the function of that name has the header's signature.
            function($feature, $name).map(|f| unsafe { std::mem::transmute::<*mut c_void, $t>(f) })
        };
    }
    let mut functions = Functions::default();
    if plan.dlss {
        functions.dlss_optimal = f!(abi::FEATURE_DLSS, c"slDLSSGetOptimalSettings", abi::SlDlssGetOptimalSettings);
        functions.dlss_set_options = f!(abi::FEATURE_DLSS, c"slDLSSSetOptions", abi::SlDlssSetOptions);
        let ready = functions.dlss_optimal.is_some() && functions.dlss_set_options.is_some();
        log_version(sl, abi::FEATURE_DLSS, "DLSS Super Resolution");
        DLSS_READY.store(ready, Release);
    }
    if plan.framegen {
        functions.dlssg_set_options = f!(abi::FEATURE_DLSS_G, c"slDLSSGSetOptions", abi::SlDlssgSetOptions);
        functions.dlssg_get_state = f!(abi::FEATURE_DLSS_G, c"slDLSSGGetState", abi::SlDlssgGetState);
        functions.reflex_set_options = f!(abi::FEATURE_REFLEX, c"slReflexSetOptions", abi::SlReflexSetOptions);
        functions.pcl_set_marker = f!(abi::FEATURE_PCL, c"slPCLSetMarker", abi::SlPclSetMarker);
        log_version(sl, abi::FEATURE_DLSS_G, "DLSS Frame Generation");
        log_version(sl, abi::FEATURE_REFLEX, "Reflex");
        let have = functions.dlssg_set_options.is_some()
            && functions.dlssg_get_state.is_some()
            && functions.reflex_set_options.is_some()
            && functions.pcl_set_marker.is_some();
        if have && framegen_times() != 0 {
            set_reflex(&functions, true);
            calls().reflex_on = true;
        }
        FG_READY.store(have, Release);
        if !have {
            tracing::warn!(target: "nova", "DLSS Frame Generation stays off: missing feature functions");
        }
    }
    let _ = FUNCTIONS.set(functions);
}

fn set_reflex(functions: &Functions, on: bool) {
    let Some(reflex) = functions.reflex_set_options else { return };
    let options = abi::ReflexOptions {
        base: abi::BaseStructure::new(abi::REFLEX_OPTIONS, 1),
        mode: if on { abi::REFLEX_LOW_LATENCY } else { abi::REFLEX_OFF },
        frame_limit_us: 0,
        use_markers_to_optimize: false,
        virtual_key: 0,
        id_thread: 0,
    };
    // SAFETY: filled options.
    let code = unsafe { reflex(&options) };
    tracing::info!(target: "nova", on, code, result = abi::result_name(code), "Streamline: Reflex low latency");
}

fn log_version(sl: &Sl, feature: u32, name: &str) {
    let mut version = abi::FeatureVersion {
        base: abi::BaseStructure::new(abi::FEATURE_VERSION, 1),
        version_sl: abi::Version::default(),
        version_ngx: abi::Version::default(),
    };
    // SAFETY: a structure to fill.
    let code = unsafe { (sl.get_feature_version)(feature, &mut version) };
    if code == 0 {
        tracing::info!(target: "nova", streamline = %version.version_sl, ngx = %version.version_ngx, "Streamline: {name} loaded");
    } else {
        tracing::warn!(target: "nova", "Streamline: {name} has no version: {} ({code})", abi::result_name(code));
    }
}

/// Creates the direct command queue through Streamline's device proxy when
/// Frame Generation is ready. Returns `(native_queue, proxy_queue)`: use the
/// native queue for normal submissions and the proxy queue for swap chain
/// creation ([`swap_chain_factory`]).
pub fn proxied_queue(
    device: &ID3D12Device,
    desc: &D3D12_COMMAND_QUEUE_DESC,
) -> Option<(ID3D12CommandQueue, ID3D12CommandQueue)> {
    if !FG_READY.load(Acquire) {
        return None;
    }
    let sl = SL.get()?;
    let mut raw = device.as_raw();
    // SAFETY: an owned reference of ours; on success `raw` is a new proxy
    // that holds its own reference to the device.
    let code = unsafe { (sl.upgrade_interface)(&mut raw) };
    if code != 0 || raw.is_null() || raw == device.as_raw() {
        tracing::warn!(target: "nova", "Streamline: the device was not upgraded: {} ({code})", abi::result_name(code));
        FG_READY.store(false, Release);
        return None;
    }
    // SAFETY: the proxy's one reference, now ours.
    let proxy_device = unsafe { ID3D12Device::from_raw(raw) };
    // SAFETY: plain queue creation through the proxy.
    let proxy_queue: ID3D12CommandQueue = match unsafe { proxy_device.CreateCommandQueue(desc) } {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!(target: "nova", error = %e, "Streamline: no queue from the device proxy");
            FG_READY.store(false, Release);
            return None;
        }
    };
    let mut native = std::ptr::null_mut();
    // SAFETY: a proxy queue; the native one comes back with a reference.
    let code = unsafe { (sl.get_native_interface)(proxy_queue.as_raw(), &mut native) };
    if code != 0 || native.is_null() {
        tracing::warn!(target: "nova", "Streamline: no native queue behind the proxy: {} ({code})", abi::result_name(code));
        FG_READY.store(false, Release);
        return None;
    }
    // SAFETY: the reference slGetNativeInterface added.
    let native_queue = unsafe { ID3D12CommandQueue::from_raw(native) };
    tracing::info!(target: "nova", "Streamline: the direct queue was made through the device proxy (frame generation)");
    let _ = PROXIES.set(Proxies { _device: proxy_device, queue: proxy_queue.clone() });
    Some((native_queue, proxy_queue))
}

/// For frame generation: Streamline's proxy of `factory` and the queue proxy
/// to create the swap chain with; `None` to create it as before.
pub fn swap_chain_factory(factory: &IDXGIFactory2) -> Option<(IDXGIFactory2, ID3D12CommandQueue)> {
    if !FG_READY.load(Acquire) {
        return None;
    }
    let sl = SL.get()?;
    let queue = PROXIES.get()?.queue.clone();
    let mut raw = factory.as_raw();
    // SAFETY: as for the device: a new proxy with its own reference.
    let code = unsafe { (sl.upgrade_interface)(&mut raw) };
    if code != 0 || raw.is_null() || raw == factory.as_raw() {
        tracing::warn!(target: "nova", "Streamline: the DXGI factory was not upgraded: {} ({code})", abi::result_name(code));
        FG_READY.store(false, Release);
        return None;
    }
    // SAFETY: the proxy's reference, now ours.
    let proxy = unsafe { IDXGIFactory2::from_raw(raw) };
    Some((proxy, queue))
}

/// Records whether the swap chain was created through Streamline's proxy, and
/// captures its back buffer count for `DlssgOptions`.
pub fn swap_chain_made(proxied: bool, swap_chain: &IDXGISwapChain3) {
    // SAFETY: live swap chain query.
    if let Ok(desc) = unsafe { swap_chain.GetDesc1() }
        && desc.BufferCount > 0
    {
        BACK_BUFFERS.store(desc.BufferCount, Relaxed);
    }
    SWAP_CHAIN_PROXIED.store(proxied, Release);
    HUDLESS_WANTED.store(proxied && FG_READY.load(Acquire) && PLAN.get().is_some_and(|p| p.asked.hudless), Release);
    if proxied {
        tracing::info!(
            target: "nova",
            buffers = BACK_BUFFERS.load(Relaxed),
            "Streamline: swap chain is Streamline's proxy; DLSS Frame Generation can run on its presents"
        );
    } else {
        FG_READY.store(false, Release);
        tracing::warn!(target: "nova", "Streamline: swap chain is not proxied; frame generation off");
    }
}

/// `NVRT_STREAMLINE_PRESENT=1`, DLSS without frame generation: Streamline's
/// proxy of `swap_chain` so Streamline observes presents. Returns `swap_chain`
/// unchanged if the switch is off, frame generation owns it, or upgrade fails.
pub fn present_hooked(swap_chain: IDXGISwapChain3) -> IDXGISwapChain3 {
    let (Some(plan), Some(sl)) = (PLAN.get(), SL.get()) else { return swap_chain };
    if !plan.asked.present_hook || !plan.dlss || !DLSS_READY.load(Acquire) || SWAP_CHAIN_PROXIED.load(Acquire) {
        return swap_chain;
    }
    let mut raw = swap_chain.as_raw();
    // SAFETY: an owned reference of ours; on success `raw` is a new proxy
    // holding its own reference to the swap chain.
    let code = unsafe { (sl.upgrade_interface)(&mut raw) };
    if code != 0 || raw.is_null() || raw == swap_chain.as_raw() {
        tracing::warn!(
            target: "nova",
            "Streamline: the swap chain was not upgraded: {} ({code}); presents stay unseen by Streamline",
            abi::result_name(code)
        );
        return swap_chain;
    }
    tracing::info!(target: "nova", "Streamline: swap chain upgraded (NVRT_STREAMLINE_PRESENT=1)");
    PRESENT_HOOKED.store(true, Release);
    // SAFETY: the proxy's one reference, now ours.
    unsafe { IDXGISwapChain3::from_raw(raw) }
}

/// Swap chain buffers are about to be resized: switch frame generation off
/// until the next present with an upscaling.
pub fn resizing() {
    if !FG_READY.load(Acquire) || !SWAP_CHAIN_PROXIED.load(Acquire) {
        return;
    }
    let Some(set_options) = FUNCTIONS.get().and_then(|f| f.dlssg_set_options) else { return };
    let mut calls = calls();
    if calls.framegen_on {
        let options = abi::DlssgOptions::new(abi::DLSSG_OFF);
        let viewport = abi::ViewportHandle::new(VIEWPORT_FG);
        // SAFETY: filled options.
        unsafe { set_options(&viewport, &options) };
        calls.framegen_on = false;
        calls.framegen_times = 0;
        FG_PER.store(FG_DISABLED, Relaxed);
    }
}

fn frame_token(sl: &Sl, index: u32) -> Option<*mut abi::FrameToken> {
    let mut token = std::ptr::null_mut();
    // SAFETY: an out pointer and an index.
    let code = unsafe { (sl.get_new_frame_token)(&mut token, &index) };
    (code == 0 && !token.is_null()).then_some(token)
}

/// Checks whether `wanted` (a D3D12 resource state bitmask) is legal on `tex`,
/// falling back to shader resource (`0xc0`) for inputs when a flag is absent.
fn legal_state(tex: &ID3D12Resource, wanted: u32) -> u32 {
    let s = D3D12_RESOURCE_STATES(wanted as i32);
    if s == D3D12_RESOURCE_STATE_UNORDERED_ACCESS && !crate::present::has_flag(tex, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {
        return 0xc0;
    }
    if (s == D3D12_RESOURCE_STATE_DEPTH_WRITE || s == D3D12_RESOURCE_STATE_DEPTH_READ)
        && !crate::present::has_flag(tex, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
    {
        return 0xc0;
    }
    if s == D3D12_RESOURCE_STATE_RENDER_TARGET && !crate::present::has_flag(tex, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET) {
        return 0xc0;
    }
    wanted
}

/// Handles a title FidelityFX upscale dispatch on `NovaList`:
/// - Notes depth and motion vectors for DLSS Frame Generation when active.
/// - Records DLSS Super Resolution into the title's `NovaList` when DLSS is
///   enabled and ready, then restores the list's D3D12 state via `draw::after_cut`.
///
/// Returns `true` if DLSS recorded the upscaling (the caller skips the title's
/// own FidelityFX dispatch), or `false` if the title's own upscaler should run.
pub fn upscale(up: &Upscale) -> bool {
    if DLSS_GIVEN_UP.load(Relaxed) {
        return false;
    }
    let Some(plan) = PLAN.get() else { return false };
    let dlss = plan.dlss && DLSS_READY.load(Acquire);
    let framegen = plan.framegen && FG_READY.load(Acquire);
    if !dlss && !framegen {
        return false;
    }
    if up.list.is_null() || [COLOUR, DEPTH, MOTION, OUTPUT].iter().any(|&i| up.resources[i].0.is_null()) {
        return false;
    }
    if up.camera.render.contains(&0) || up.camera.output.contains(&0) {
        return false;
    }
    let mut guard = nova_d3d12x::list::host_of(up.list as nova_d3d12x::object::This);
    let Some(host_box) = guard.as_mut() else { return false };
    let Some(l) = host_box.as_any().downcast_mut::<crate::present::NovaList>() else { return false };
    if !l.open {
        return false;
    }
    let id = NEXT_ID.fetch_add(1, Relaxed) + 1;
    if framegen {
        note(l, up, id);
    }
    if !dlss {
        return false;
    }
    if evaluate(l, up, id) {
        crate::draw::after_cut(l);
        l.work = true;
        true
    } else {
        false
    }
}

/// The inputs of an upscaling for frame generation.
struct Noted {
    id: u64,
    list_key: u64,
    depth: (ID3D12Resource, u32),
    motion: (ID3D12Resource, u32),
    camera: plan::Camera,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Noted {}

static PENDING: Mutex<Vec<Noted>> = Mutex::new(Vec::new());
static SUBMITTED: Mutex<Option<Noted>> = Mutex::new(None);
static PRESENTED_ID: AtomicU64 = AtomicU64::new(0);

fn note(l: &mut crate::present::NovaList, up: &Upscale, id: u64) {
    let depth_res = up.resources[DEPTH].0 as nova_d3d12x::object::This;
    let motion_res = up.resources[MOTION].0 as nova_d3d12x::object::This;
    let (Some(depth), Some(motion)) = (crate::present::texture_of(depth_res), crate::present::texture_of(motion_res)) else {
        once!(warn, "DLSS Frame Generation: upscale depth or motion has no host texture");
        return;
    };
    let depth_state = l
        .states
        .current(&depth)
        .map_or_else(|| legal_state(&depth, plan::input_state(up.resources[DEPTH].1)), |s| s.0 as u32);
    let motion_state = l
        .states
        .current(&motion)
        .map_or_else(|| legal_state(&motion, plan::input_state(up.resources[MOTION].1)), |s| s.0 as u32);
    l.held.push(depth.clone());
    l.held.push(motion.clone());
    let mut pending = lock(&PENDING);
    pending.retain(|n| id.saturating_sub(n.id) < 32);
    pending.push(Noted {
        id,
        list_key: l.list.as_raw() as u64,
        depth: (depth, depth_state),
        motion: (motion, motion_state),
        camera: up.camera,
    });
}

fn take_pending(key: u64) -> Option<Noted> {
    if key == 0 {
        return None;
    }
    let mut pending = lock(&PENDING);
    let at = pending.iter().position(|n| n.id == key || n.list_key == key)?;
    Some(pending.swap_remove(at))
}

/// Marks a list's noted upscaling as submitted (`key` may be either the
/// upscale `id` or `list.as_raw() as u64`).
pub fn submitted(key: u64) {
    while let Some(noted) = take_pending(key) {
        let mut latest = lock(&SUBMITTED);
        if latest.as_ref().is_none_or(|l| l.id < noted.id) {
            *latest = Some(noted);
        }
    }
}

/// Discards any pending noted upscaling for a list that was reset without
/// being submitted (`key` may be either the upscale `id` or `list.as_raw() as u64`).
pub fn discard_pending(key: u64) {
    while take_pending(key).is_some() {}
}

type Textures = [Option<(ID3D12Resource, u32)>; 7];

fn evaluate(l: &mut crate::present::NovaList, up: &Upscale, id: u64) -> bool {
    let Some(plan) = PLAN.get() else { return false };
    let camera = up.camera;
    let fail = |why: &str| {
        FAILED.fetch_add(1, Relaxed);
        tracing::warn!(target: "nova", id, "DLSS: upscaling not recorded: {why}");
        false
    };
    let used = |i: usize| {
        !up.resources[i].0.is_null()
            && (i != REACTIVE || plan.asked.reactive)
            && (i != EXPOSURE || camera.flags & plan::FFX_AUTO_EXPOSURE == 0)
    };
    let mut textures: Textures = Default::default();
    for i in [COLOUR, DEPTH, MOTION, EXPOSURE, REACTIVE, OUTPUT] {
        if !used(i) {
            continue;
        }
        let (resource, state) = up.resources[i];
        let Some(tex) = crate::present::texture_of(resource as nova_d3d12x::object::This) else {
            return fail("a texture has no host copy");
        };
        let wanted = if i == OUTPUT { plan::output_state(state) } else { plan::input_state(state) };
        let actual = legal_state(&tex, wanted);
        if i == OUTPUT && actual != wanted {
            return fail("the output texture lacks ALLOW_UNORDERED_ACCESS");
        }
        l.states.want(&l.list, &tex, D3D12_RESOURCE_STATES(actual as i32));
        l.held.push(tex.clone());
        textures[i] = Some((tex, actual));
    }
    let recorded = match record(l.list.as_raw(), &textures, &camera, up.pre_exposure, id) {
        Ok(recorded) => recorded,
        Err(why) => return fail(&why),
    };
    EVALUATED.fetch_add(1, Relaxed);
    let all = EVALUATED_ALL.fetch_add(1, Relaxed) + 1;
    if recorded.over_budget {
        OVER_BUDGET.fetch_add(1, Relaxed);
        if OVER_BUDGET_ALL.fetch_add(1, Relaxed) == 0 {
            tracing::warn!(target: "nova", id, "DLSS: Streamline recorded an upscaling with VRAM past budget (code 39)");
        }
    }
    if all == 1 || recorded.changed {
        tracing::info!(
            target: "nova",
            render = ?camera.render,
            output = ?camera.output,
            mode = plan::sl_mode_name(recorded.mode),
            asked = plan.asked.mode.name(),
            preset = plan::preset_name(plan::resolve(plan.asked.preset, recorded.mode)),
            optimal = ?recorded.optimal,
            hdr = camera.flags & plan::FFX_HIGH_DYNAMIC_RANGE != 0,
            depth_inverted = camera.depth_inverted(),
            auto_exposure = textures[EXPOSURE].is_none(),
            reactive = textures[REACTIVE].is_some(),
            display_motion_vectors = camera.display_motion_vectors(),
            jitter = ?recorded.jitter,
            mvec_scale = ?recorded.mvec_scale,
            evaluations = all,
            "DLSS: upscaling recorded in place of the title's FidelityFX"
        );
    }
    true
}

struct Recorded {
    mode: u32,
    optimal: Option<[u32; 2]>,
    changed: bool,
    jitter: [f32; 2],
    mvec_scale: [f32; 2],
    over_budget: bool,
}

fn evaluated(code: i32) -> Option<bool> {
    match code {
        0 => Some(false),
        OUT_OF_VRAM => Some(true),
        _ => None,
    }
}

fn state_read(code: i32) -> bool {
    matches!(code, 0 | OUT_OF_VRAM)
}

fn most_generated(code: i32, max: u32) -> u32 {
    if state_read(code) { max.max(1) } else { 1 }
}

fn record(list: *mut c_void, textures: &Textures, camera: &plan::Camera, pre_exposure: f32, id: u64) -> Result<Recorded, String> {
    let (Some(plan), Some(sl), Some(functions)) = (PLAN.get(), SL.get(), FUNCTIONS.get()) else {
        return Err("Streamline is not ready".into());
    };
    let (Some(optimal_of), Some(set_options)) = (functions.dlss_optimal, functions.dlss_set_options) else {
        return Err("no DLSS functions".into());
    };
    let mut calls = calls();
    let output = camera.output;
    let answered = |calls: &mut Calls, mode: u32| -> Option<[[u32; 2]; 3]> {
        if let Some(&(_, _, sizes)) = calls.optimal.iter().find(|(o, m, _)| *o == output && *m == mode) {
            return sizes;
        }
        let options = abi::DlssOptions::new(mode, output, plan::resolve(plan.asked.preset, mode));
        let mut settings = abi::DlssOptimalSettings::default();
        // SAFETY: filled options and a structure to fill.
        let code = unsafe { optimal_of(&options, &mut settings) };
        let sizes = (code == 0 && settings.optimal_render_width > 0).then_some([
            [settings.optimal_render_width, settings.optimal_render_height],
            [settings.render_width_min, settings.render_height_min],
            [settings.render_width_max, settings.render_height_max],
        ]);
        calls.optimal.push((output, mode, sizes));
        sizes
    };
    let range = std::env::var_os("NVRT_DLSS_RANGE").is_none_or(|v| v != "0");
    let render = camera.render;
    let optimal = |calls: &mut Calls, mode: u32| -> Option<[u32; 2]> {
        let [opt, min, max] = answered(calls, mode)?;
        let smaller = opt[0] < render[0] || opt[1] < render[1];
        let held = min[0] <= render[0] && min[1] <= render[1] && max[0] >= render[0] && max[1] >= render[1];
        if range && smaller && held {
            return Some(max);
        }
        Some(opt)
    };
    let sizes: Vec<(u32, Option<[u32; 2]>)> = plan::MODES.iter().map(|&m| (m, optimal(&mut calls, m))).collect();
    let optimal_of_mode = |m: u32| sizes.iter().find(|s| s.0 == m).and_then(|s| s.1);
    let Some(mode) = plan::pick_mode(camera.render, output, optimal_of_mode) else {
        if let Some(fixed) = plan::one_size_for_all(&sizes) {
            once!(
                warn,
                "DLSS answers {fixed:?} for every mode, so the {:?} scene fits none (check NVIDIA App DLSS override)",
                camera.render
            );
        }
        return Err(format!("no DLSS mode takes a {:?} render for a {output:?} output", camera.render));
    };
    let mut options = abi::DlssOptions::new(mode, output, plan::resolve(plan.asked.preset, mode));
    options.pre_exposure = if pre_exposure > 0.0 { pre_exposure } else { 1.0 };
    options.color_buffers_hdr = abi::boolean(camera.flags & plan::FFX_HIGH_DYNAMIC_RANGE != 0);
    options.use_auto_exposure = abi::boolean(textures[EXPOSURE].is_none());
    let viewport = abi::ViewportHandle::new(VIEWPORT_DLSS);
    // SAFETY: filled options for our viewport.
    let code = unsafe { set_options(&viewport, &options) };
    if code != 0 {
        return Err(format!("slDLSSSetOptions: {} ({code})", abi::result_name(code)));
    }
    let changed = calls.last != Some((mode, camera.render, output));
    calls.last = Some((mode, camera.render, output));
    *lock(&LAST_UPSCALE) = Some((mode, camera.render, output, plan.asked.preset, std::time::Instant::now()));
    let token = frame_token(sl, id as u32).ok_or("no frame token")?;
    let constants = camera.constants(plan.asked.jitter, plan.asked.mvec);
    // SAFETY: constants for this frame and viewport.
    let code = unsafe { (sl.set_constants)(&constants, token, &viewport) };
    if code != 0 {
        return Err(format!("slSetConstants: {} ({code})", abi::result_name(code)));
    }
    let kinds = [
        (COLOUR, abi::BUFFER_SCALING_INPUT_COLOR, camera.render),
        (DEPTH, abi::BUFFER_DEPTH, camera.render),
        (MOTION, abi::BUFFER_MOTION_VECTORS, camera.motion_size()),
        (EXPOSURE, abi::BUFFER_EXPOSURE, [1, 1]),
        (REACTIVE, abi::BUFFER_BIAS_CURRENT_COLOR_HINT, camera.render),
        (OUTPUT, abi::BUFFER_SCALING_OUTPUT_COLOR, output),
    ];
    let mut resources: Vec<(abi::Resource, u32, [u32; 2])> = kinds
        .iter()
        .filter_map(|&(i, kind, size)| {
            textures[i].as_ref().map(|(t, state)| (abi::Resource::texture(t.as_raw(), *state), kind, size))
        })
        .collect();
    let mut tags: Vec<abi::ResourceTag> = resources
        .iter_mut()
        .map(|(r, kind, size)| abi::ResourceTag::new(r, *kind, abi::VALID_UNTIL_EVALUATE, abi::Extent::sized(*size)))
        .collect();
    let mut inputs: Vec<*const abi::BaseStructure> = vec![std::ptr::from_ref(&viewport.base)];
    inputs.extend(tags.iter_mut().map(|t| std::ptr::from_ref(&t.base)));
    // SAFETY: an open command list; inputs that live through the call.
    let code = unsafe { (sl.evaluate_feature)(abi::FEATURE_DLSS, token, inputs.as_ptr(), inputs.len() as u32, list) };
    let Some(over_budget) = evaluated(code) else {
        return Err(format!("slEvaluateFeature: {} ({code})", abi::result_name(code)));
    };
    Ok(Recorded {
        mode,
        optimal: optimal_of_mode(mode),
        changed,
        jitter: constants.jitter_offset,
        mvec_scale: constants.mvec_scale,
        over_budget,
    })
}

/// The title's FidelityFX upscaler `context` was destroyed: wait for in-flight
/// GPU work and free DLSS's resources for the viewport.
pub fn upscaler_destroyed(context: u64) {
    let (Some(sl), true) = (SL.get(), DLSS_READY.load(Acquire)) else { return };
    let _ = context;
    if let Some(g) = crate::present::gpu() {
        crate::present::flush_submit_queue();
        g.wait_for(g.submitted());
    }
    let viewport = abi::ViewportHandle::new(VIEWPORT_DLSS);
    let mut calls = calls();
    // SAFETY: our viewport; nothing that names it is in flight.
    let code = unsafe { (sl.free_resources)(abi::FEATURE_DLSS, &viewport) };
    calls.last = None;
    tracing::info!(target: "nova", code, result = abi::result_name(code), "DLSS: upscaler destroyed; freed resources");
}

// ---------- HUD-less capture (Series X single-plane interface composite) ----------

static SHOWN: [std::sync::atomic::AtomicUsize; 4] = [const { std::sync::atomic::AtomicUsize::new(0) }; 4];
static SHOWN_NEXT: AtomicU32 = AtomicU32::new(0);

struct Copied {
    id: u64,
    list_key: u64,
    target: usize,
    texture: ID3D12Resource,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Copied {}

static HUD_PENDING: Mutex<Vec<Copied>> = Mutex::new(Vec::new());
static HUD_SUBMITTED: Mutex<Vec<Copied>> = Mutex::new(Vec::new());
static HUD_NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct HudlessTextures {
    size: [u32; 2],
    format: i32,
    textures: [ID3D12Resource; 2],
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for HudlessTextures {}

static HUD_TEXTURES: Mutex<Option<HudlessTextures>> = Mutex::new(None);

fn hudless_swap_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format.0 as u32 {
        9..=10 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        23..=26 => DXGI_FORMAT_R10G10B10A2_UNORM,
        27..=32 => DXGI_FORMAT_R8G8B8A8_UNORM,
        87..=93 => DXGI_FORMAT_B8G8R8A8_UNORM,
        _ => return None,
    })
}

fn hudless_texture(target: &ID3D12Resource, id: u64) -> Option<ID3D12Resource> {
    // SAFETY: a live texture.
    let desc = unsafe { target.GetDesc() };
    let plain = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.DepthOrArraySize == 1
        && desc.MipLevels == 1
        && desc.SampleDesc.Count == 1;
    let format = hudless_swap_format(desc.Format).filter(|_| plain)?;
    let size = [desc.Width as u32, desc.Height];
    let mut textures = lock(&HUD_TEXTURES);
    if textures.as_ref().is_none_or(|t| t.size != size || t.format != format.0) {
        let device = &crate::present::gpu()?.device;
        let _va = crate::mem::driver_allocates();
        let make = || make_texture(device, size, format, D3D12_RESOURCE_FLAG_NONE, COPY_DEST);
        match (make(), make()) {
            (Ok(a), Ok(b)) => *textures = Some(HudlessTextures { size, format: format.0, textures: [a, b] }),
            (Err(e), _) | (_, Err(e)) => {
                once!(warn, error = %e, "DLSS Frame Generation: could not allocate HUD-less copy textures");
                return None;
            }
        }
    }
    textures.as_ref().map(|t| t.textures[(id % 2) as usize].clone())
}

fn make_texture(
    device: &ID3D12Device,
    size: [u32; 2],
    format: DXGI_FORMAT,
    flags: D3D12_RESOURCE_FLAGS,
    state: u32,
) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain texture creation.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATES(state as i32), None, &mut made)?;
    }
    made.ok_or_else(windows::core::Error::empty)
}

/// Captures a copy of `target` before the title's interface composite draw into
/// a presented texture. Returns the capture id if recorded.
pub fn hudless_capture(l: &mut crate::present::NovaList, target: &ID3D12Resource) -> Option<u64> {
    if !hudless_wanted() || !l.open {
        return None;
    }
    let shown = target.as_raw() as usize;
    if !SHOWN.iter().any(|s| s.load(Relaxed) == shown) {
        return None;
    }
    let id = HUD_NEXT_ID.fetch_add(1, Relaxed) + 1;
    let copy = hudless_texture(target, id)?;
    let prev_state = l.states.current(target);
    l.states.want(&l.list, target, D3D12_RESOURCE_STATE_COPY_SOURCE);
    // SAFETY: an open list; source is COPY_SOURCE, destination is COPY_DEST, matching size and family.
    unsafe { l.list.CopyResource(&copy, target) };
    if let Some(prev) = prev_state {
        l.states.want(&l.list, target, prev);
    }
    l.held.push(copy.clone());
    l.held.push(target.clone());
    l.work = true;
    let mut pending = lock(&HUD_PENDING);
    pending.retain(|c| id.saturating_sub(c.id) < 16);
    pending.push(Copied { id, list_key: l.list.as_raw() as u64, target: shown, texture: copy });
    once!(info, "DLSS Frame Generation: captured HUD-less colour in front of interface composite");
    Some(id)
}

/// Marks a HUD-less capture as submitted (`key` may be either the id returned
/// by [`hudless_capture`] or `list.as_raw() as u64`).
pub fn hudless_submitted(key: u64) {
    if key == 0 {
        return;
    }
    let copied = {
        let mut pending = lock(&HUD_PENDING);
        let at = pending.iter().position(|c| c.id == key || c.list_key == key);
        at.map(|i| pending.swap_remove(i))
    };
    if let Some(copied) = copied {
        let mut submitted = lock(&HUD_SUBMITTED);
        if submitted.len() >= 8 {
            submitted.remove(0);
        }
        submitted.push(copied);
    }
}

fn hudless_for(shown: &ID3D12Resource) -> Option<ID3D12Resource> {
    let shown = shown.as_raw() as usize;
    if !SHOWN.iter().any(|s| s.load(Relaxed) == shown) {
        SHOWN[SHOWN_NEXT.fetch_add(1, Relaxed) as usize % SHOWN.len()].store(shown, Relaxed);
    }
    let mut submitted = lock(&HUD_SUBMITTED);
    let first = submitted.iter().position(|c| c.target == shown).map(|i| submitted.remove(i));
    submitted.retain(|c| c.target != shown);
    first.map(|c| c.texture)
}

// ---------- Present hooks (DLSS Frame Generation) ----------

/// The planes a present shows, the host states they are in, and the back
/// buffer's size.
pub struct Planes<'a> {
    pub base: (&'a ID3D12Resource, u32),
    pub overlay: Option<(&'a ID3D12Resource, u32)>,
    pub size: [u32; 2],
}

/// What [`present_begins`] began, passed to [`present_ends`].
pub struct Presenting {
    token: *mut abi::FrameToken,
    frame: u32,
}

/// Frames shown per rendered frame as asked at startup (`NVRT_FRAMEGEN_X=2..6`,
/// default 2; 0 = ready but off).
pub fn framegen_times() -> u32 {
    static TIMES: OnceLock<u32> = OnceLock::new();
    *TIMES.get_or_init(|| {
        std::env::var("NVRT_FRAMEGEN_X")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map_or(2, |n| if n == 0 { 0 } else { n.clamp(2, 6) })
    })
}

static FG_WANTED: AtomicU32 = AtomicU32::new(u32::MAX);
const FG_DISABLED: u64 = u64::MAX;
const FG_AWAITING_SAMPLE: u64 = u64::MAX - 1;
static FG_PER: AtomicU64 = AtomicU64::new(FG_DISABLED);

fn framegen_wanted() -> u32 {
    match FG_WANTED.load(Relaxed) {
        u32::MAX => framegen_times(),
        n => n,
    }
}

/// Switches frame generation off (0) or to `times` (2..=6) from the next present.
pub fn set_framegen(times: u32) {
    FG_WANTED.store(if times == 0 { 0 } else { times.clamp(2, 6) }, Relaxed);
    tracing::info!(target: "nova", times, "DLSS Frame Generation: multiplier updated");
}

/// Frames shown per rendered frame as last reported by Streamline (1 when off).
pub fn shown_per_frame() -> u32 {
    match FG_PER.load(Relaxed) {
        FG_DISABLED | FG_AWAITING_SAMPLE => 1,
        count => (count as u32).max(1),
    }
}

unsafe extern "C" fn present_error(error: *const i32) {
    // SAFETY: the error pointer is valid for the duration of the callback.
    let code = unsafe { error.as_ref() }.copied().unwrap_or(0);
    once!(warn, hresult = format_args!("{:#x}", code as u32), "DLSS Frame Generation: a present failed");
}

fn dlssg_generated_frames(on: bool, wanted: u32, max_supported: impl FnOnce() -> u32) -> (u32, Option<u32>) {
    if !on {
        return (1, None);
    }
    let asked = wanted.max(2) - 1;
    if asked > 1 {
        let most = max_supported().max(1);
        if asked > most {
            return (most, Some(asked));
        }
    }
    (asked, None)
}

/// Before the swap chain's `Present` of title frame `frame`: sends PCL latency
/// markers, sets frame constants and resource tags, and toggles `slDLSSGSetOptions`.
pub fn present_begins(frame: u64, planes: Planes<'_>, video: bool) -> Option<Presenting> {
    if !FG_READY.load(Acquire) || !SWAP_CHAIN_PROXIED.load(Acquire) {
        return None;
    }
    let hudless = if planes.overlay.is_none() && hudless_wanted() { hudless_for(planes.base.0) } else { None };
    let (Some(sl), Some(functions)) = (SL.get(), FUNCTIONS.get()) else { return None };
    let (Some(set_options), Some(marker)) = (functions.dlssg_set_options, functions.pcl_set_marker) else { return None };
    let frame_u32 = frame as u32;
    let token = frame_token(sl, frame_u32)?;
    let mark = |m: u32| {
        // SAFETY: a marker for a token of ours.
        unsafe { marker(m, token) };
    };
    let mut calls = calls();
    if calls.simulating != Some(frame_u32) {
        mark(abi::SIMULATION_START);
    }
    calls.simulating = None;
    mark(abi::SIMULATION_END);
    mark(abi::RENDER_SUBMIT_START);
    mark(abi::RENDER_SUBMIT_END);

    let fresh = {
        let latest = lock(&SUBMITTED);
        latest
            .as_ref()
            .filter(|n| n.id > PRESENTED_ID.load(Relaxed))
            .map(|n| (n.id, n.depth.clone(), n.motion.clone(), n.camera))
    };
    let viewport = abi::ViewportHandle::new(VIEWPORT_FG);
    let on = if let Some((id, (depth_tex, depth_state), (motion_tex, motion_state), camera)) = fresh {
        PRESENTED_ID.store(id, Relaxed);
        let plan = PLAN.get()?;
        let camera = camera.planes_in_order();
        let constants = camera.constants(plan.asked.jitter, plan.asked.mvec);
        // SAFETY: constants for this frame and viewport.
        let code = unsafe { (sl.set_constants)(&constants, token, &viewport) };
        if code != 0 {
            once!(warn, "DLSS Frame Generation: slSetConstants: {} ({code})", abi::result_name(code));
        }
        let mut resources = vec![
            (abi::Resource::texture(depth_tex.as_raw(), depth_state), abi::BUFFER_DEPTH, camera.render),
            (abi::Resource::texture(motion_tex.as_raw(), motion_state), abi::BUFFER_MOTION_VECTORS, camera.motion_size()),
        ];
        if let Some((over, over_state)) = planes.overlay {
            resources.push((abi::Resource::texture(planes.base.0.as_raw(), planes.base.1), abi::BUFFER_HUDLESS_COLOR, planes.size));
            resources.push((abi::Resource::texture(over.as_raw(), over_state), abi::BUFFER_UI_COLOR_AND_ALPHA, planes.size));
        } else if let Some(copy) = &hudless {
            resources.push((abi::Resource::texture(copy.as_raw(), COPY_DEST), abi::BUFFER_HUDLESS_COLOR, planes.size));
        }
        let tags: Vec<abi::ResourceTag> = resources
            .iter_mut()
            .map(|(r, kind, size)| abi::ResourceTag::new(r, *kind, abi::VALID_UNTIL_PRESENT, abi::Extent::sized(*size)))
            .collect();
        // SAFETY: tags of live textures in their current states.
        let code = unsafe { (sl.set_tag_for_frame)(token, &viewport, tags.as_ptr(), tags.len() as u32, std::ptr::null_mut()) };
        if code != 0 {
            once!(warn, "DLSS Frame Generation: slSetTagForFrame: {} ({code})", abi::result_name(code));
        }
        once!(
            info,
            render = ?camera.render,
            output = ?camera.output,
            back_buffer = ?planes.size,
            interface_plane = planes.overlay.is_some(),
            hudless_copy = hudless.is_some(),
            "DLSS Frame Generation: first frame with depth and motion vectors tagged"
        );
        if video { false } else { code == 0 }
    } else {
        if calls.framegen_on {
            let tags = [abi::BUFFER_DEPTH, abi::BUFFER_MOTION_VECTORS, abi::BUFFER_HUDLESS_COLOR, abi::BUFFER_UI_COLOR_AND_ALPHA]
                .map(|kind| abi::ResourceTag::new(std::ptr::null_mut(), kind, abi::VALID_UNTIL_PRESENT, abi::Extent::sized(planes.size)));
            // SAFETY: null tags.
            unsafe { (sl.set_tag_for_frame)(token, &viewport, tags.as_ptr(), tags.len() as u32, std::ptr::null_mut()) };
        }
        false
    };

    let wanted = framegen_wanted();
    if (wanted != 0) != calls.reflex_on {
        set_reflex(functions, wanted != 0);
        calls.reflex_on = wanted != 0;
    }
    let on = on && wanted != 0;
    let times = if on { wanted } else { 0 };
    if on != calls.framegen_on || times != calls.framegen_times {
        let buffers = BACK_BUFFERS.load(Relaxed).max(3);
        let mut options = abi::DlssgOptions::new(if on { abi::DLSSG_ON } else { abi::DLSSG_OFF });
        options.num_back_buffers = buffers;
        options.num_frames_to_generate = wanted.max(2) - 1;
        options.flags = abi::DLSSG_RETAIN_RESOURCES_WHEN_OFF;
        options.color_width = planes.size[0];
        options.color_height = planes.size[1];
        let (generated, clamped_from) = dlssg_generated_frames(on, wanted, || {
            functions.dlssg_get_state.map_or(1, |get_state| {
                let mut state = abi::DlssgState::default();
                // SAFETY: a structure to fill, with options describing back buffers and dimensions.
                let code = unsafe { get_state(&viewport, &mut state, &options) };
                most_generated(code, state.num_frames_to_generate_max)
            })
        });
        if let Some(asked) = clamped_from {
            tracing::warn!(target: "nova", asked = asked + 1, given = generated + 1, "DLSS Frame Generation: clamped to card maximum");
        }
        options.num_frames_to_generate = generated;
        options.on_error_callback = Some(present_error);
        // SAFETY: filled options for viewport 0, on the presenting thread.
        let code = unsafe { set_options(&viewport, &options) };
        tracing::info!(
            target: "nova",
            frame,
            on,
            times = if on { generated + 1 } else { 0 },
            code,
            result = abi::result_name(code),
            "DLSS Frame Generation switched"
        );
        if code == abi::RESULT_OK || code == abi::RESULT_WARN_OUT_OF_VRAM {
            calls.framegen_on = on;
            calls.framegen_times = times;
            FG_PER.store(if on { FG_AWAITING_SAMPLE } else { FG_DISABLED }, Relaxed);
        }
    }
    if calls.framegen_on {
        FG_ON.fetch_add(1, Relaxed);
    } else {
        FG_OFF.fetch_add(1, Relaxed);
    }
    drop(calls);
    mark(abi::PRESENT_START);
    Some(Presenting { token, frame: frame_u32 })
}

/// After the swap chain's `Present`: sends `PRESENT_END` and the next frame's
/// `SIMULATION_START` marker, and queries `slDLSSGGetState`.
pub fn present_ends(presenting: Option<Presenting>) {
    let Some(Presenting { token, frame }) = presenting else { return };
    let (Some(sl), Some(functions)) = (SL.get(), FUNCTIONS.get()) else { return };
    let (Some(marker), Some(get_state)) = (functions.pcl_set_marker, functions.dlssg_get_state) else { return };
    // SAFETY: a marker for this frame's token.
    unsafe { marker(abi::PRESENT_END, token) };
    let mut calls = calls();
    if let Some(next) = frame_token(sl, frame.wrapping_add(1)) {
        // SAFETY: as above, for the next frame.
        unsafe { marker(abi::SIMULATION_START, next) };
        calls.simulating = Some(frame.wrapping_add(1));
    }
    if calls.framegen_on {
        let mut state = abi::DlssgState::default();
        let viewport = abi::ViewportHandle::new(VIEWPORT_FG);
        // SAFETY: a structure to fill, no options.
        let code = unsafe { get_state(&viewport, &mut state, std::ptr::null()) };
        if state_read(code) {
            FG_PER.store(u64::from(state.num_frames_actually_presented), Relaxed);
            FG_SHOWN.fetch_add(u64::from(state.num_frames_actually_presented), Relaxed);
            let before = FG_STATUS.swap(state.status, Relaxed);
            if state.status != before {
                tracing::warn!(target: "nova", status = format_args!("{:#x}", state.status), "DLSS Frame Generation status changed");
            }
        }
    }
}

/// Periodic status line for the 5-second `nova-host` status log, or `None`
/// when Streamline is not initialized.
pub fn line() -> Option<String> {
    let plan = PLAN.get()?;
    let [done, failed, on, off, shown, over_budget] =
        [&EVALUATED, &FAILED, &FG_ON, &FG_OFF, &FG_SHOWN, &OVER_BUDGET].map(|c| c.swap(0, Relaxed));
    let mut parts = Vec::new();
    if plan.dlss {
        let budget = if over_budget > 0 { format!(", {over_budget} over VRAM budget") } else { String::new() };
        parts.push(format!("DLSS: {done} ok, {failed} fail ({} total{budget})", EVALUATED_ALL.load(Relaxed)));
    }
    if plan.framegen {
        let active = if FG_READY.load(Relaxed) && SWAP_CHAIN_PROXIED.load(Relaxed) { "" } else { ", inactive" };
        parts.push(format!("DLSS-G: {on} on, {off} off, {shown} shown (status {:#x}{active})", FG_STATUS.load(Relaxed)));
    }
    if parts.is_empty() { None } else { Some(parts.join(" | ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluated_and_state_read_accept_out_of_vram() {
        assert_eq!(evaluated(0), Some(false));
        assert_eq!(evaluated(OUT_OF_VRAM), Some(true));
        assert_eq!(evaluated(15), None);
        assert!(state_read(0));
        assert!(state_read(OUT_OF_VRAM));
        assert!(!state_read(15));
        assert_eq!(most_generated(0, 5), 5);
        assert_eq!(most_generated(OUT_OF_VRAM, 5), 5);
        assert_eq!(most_generated(15, 5), 1);
    }

    #[test]
    fn dlssg_generated_frames_clamps_to_card_max() {
        assert_eq!(dlssg_generated_frames(false, 6, || 1), (1, None));
        assert_eq!(dlssg_generated_frames(true, 2, || 1), (1, None));
        assert_eq!(dlssg_generated_frames(true, 4, || 5), (3, None));
        assert_eq!(dlssg_generated_frames(true, 4, || 1), (1, Some(3)));
    }

    #[test]
    fn dlss_gives_up_only_when_nearly_every_call_fails() {
        assert!(dlss_failing(599, 600));
        assert!(dlss_failing(90, 100));
        assert!(!dlss_failing(89, 89));
        assert!(!dlss_failing(120, 1000));
    }
}
