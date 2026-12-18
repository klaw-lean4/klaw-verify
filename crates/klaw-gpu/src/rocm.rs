//! AMD ROCm HIP 런타임(`libamdhip64.so*` / `amdhip64_*.dll`) 및 HIPRTC(`libhiprtc.so*` / `hiprtc*.dll`) 동적 바인딩 백엔드.
//!
//! - 빌드 시점 ROCm SDK(`hipcc`, 헤더, 링크 라이브러리) 의존성 0건.
//! - 런타임에 `shaders/kernels.cu` 를 활성 AMD GPU 아키텍처(예: `gfx1201`, `gfx1100`, `gfx90a`)에 맞춰
//!   `hiprtcCompileProgram` 으로 `.hsaco` 코드 오브젝트로 컴파일한 뒤 `hipModuleLoadData` 로 적재한다.
//! - ROCm 5/6/7 사이에서 구조체 크기가 달라진 `hipDeviceProp_t` 를 일절 호출하지 않고 ABI 가 고정된
//!   `hipDeviceGetName`·`hipMemGetInfo` 만 사용해 버전 호환성을 보장한다.

use crate::device::DEFAULT_DISPATCH_VRAM_CAP_BYTES;
use core::ffi::{c_char, c_int, c_uint, c_void};
use libloading::Library;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;

const KERNELS_CU: &str = include_str!("../shaders/kernels.cu");

type HipInitFn = unsafe extern "system" fn(c_uint) -> c_int;
type HipGetDeviceCountFn = unsafe extern "system" fn(*mut c_int) -> c_int;
type HipSetDeviceFn = unsafe extern "system" fn(c_int) -> c_int;
type HipDeviceGetFn = unsafe extern "system" fn(*mut c_int, c_int) -> c_int;
type HipDeviceGetNameFn = unsafe extern "system" fn(*mut c_char, c_int, c_int) -> c_int;
type HipMemGetInfoFn = unsafe extern "system" fn(*mut usize, *mut usize) -> c_int;
type HipMallocFn = unsafe extern "system" fn(*mut *mut c_void, usize) -> c_int;
type HipFreeFn = unsafe extern "system" fn(*mut c_void) -> c_int;
type HipMemcpyHtoDFn = unsafe extern "system" fn(*mut c_void, *const c_void, usize) -> c_int;
type HipMemcpyDtoHFn = unsafe extern "system" fn(*mut c_void, *mut c_void, usize) -> c_int;
type HipModuleLoadDataFn = unsafe extern "system" fn(*mut *mut c_void, *const c_void) -> c_int;
type HipModuleUnloadFn = unsafe extern "system" fn(*mut c_void) -> c_int;
type HipModuleGetFunctionFn =
    unsafe extern "system" fn(*mut *mut c_void, *mut c_void, *const c_char) -> c_int;
type HipModuleLaunchKernelFn = unsafe extern "system" fn(
    *mut c_void,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    *mut c_void,
    *mut *mut c_void,
    *mut *mut c_void,
) -> c_int;
type HipDeviceSynchronizeFn = unsafe extern "system" fn() -> c_int;

type HiprtcCreateProgramFn = unsafe extern "system" fn(
    *mut *mut c_void,
    *const c_char,
    *const c_char,
    c_int,
    *const *const c_char,
    *const *const c_char,
) -> c_int;
type HiprtcDestroyProgramFn = unsafe extern "system" fn(*mut *mut c_void) -> c_int;
type HiprtcCompileProgramFn =
    unsafe extern "system" fn(*mut c_void, c_int, *const *const c_char) -> c_int;
type HiprtcGetCodeSizeFn = unsafe extern "system" fn(*mut c_void, *mut usize) -> c_int;
type HiprtcGetCodeFn = unsafe extern "system" fn(*mut c_void, *mut c_char) -> c_int;

struct HipApi {
    _helper_libs: Vec<Library>,
    _rtc_lib: Library,
    _hip_lib: Library,
    hip_init: HipInitFn,
    hip_get_device_count: HipGetDeviceCountFn,
    hip_set_device: HipSetDeviceFn,
    hip_device_get: HipDeviceGetFn,
    hip_device_get_name: HipDeviceGetNameFn,
    hip_mem_get_info: Option<HipMemGetInfoFn>,
    hip_malloc: HipMallocFn,
    hip_free: HipFreeFn,
    hip_memcpy_htod: HipMemcpyHtoDFn,
    hip_memcpy_dtoh: HipMemcpyDtoHFn,
    hip_module_load_data: HipModuleLoadDataFn,
    hip_module_unload: HipModuleUnloadFn,
    hip_module_get_function: HipModuleGetFunctionFn,
    hip_module_launch_kernel: HipModuleLaunchKernelFn,
    hip_device_synchronize: HipDeviceSynchronizeFn,
    hiprtc_create_program: HiprtcCreateProgramFn,
    hiprtc_destroy_program: HiprtcDestroyProgramFn,
    hiprtc_compile_program: HiprtcCompileProgramFn,
    hiprtc_get_code_size: HiprtcGetCodeSizeFn,
    hiprtc_get_code: HiprtcGetCodeFn,
}

unsafe fn load_sym<T: Copy>(lib: &Library, names: &[&[u8]]) -> Option<T> {
    for name in names {
        if let Ok(sym) = lib.get::<T>(name) {
            return Some(*sym);
        }
    }
    None
}

fn load_lib_path(path: &Path) -> Option<Library> {
    #[cfg(target_os = "windows")]
    {
        use libloading::os::windows::{Library as WinLibrary, LOAD_WITH_ALTERED_SEARCH_PATH};
        unsafe { WinLibrary::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .ok()
            .map(Library::from)
    }
    #[cfg(not(target_os = "windows"))]
    {
        unsafe { Library::new(path) }.ok()
    }
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn load_helper_lib_path(path: &Path) -> Option<Library> {
    #[cfg(unix)]
    {
        use libloading::os::unix::{Library as UnixLibrary, RTLD_GLOBAL, RTLD_NOW};
        unsafe { UnixLibrary::open(Some(path), RTLD_NOW | RTLD_GLOBAL) }
            .ok()
            .map(Library::from)
    }
    #[cfg(not(unix))]
    {
        load_lib_path(path)
    }
}

#[cfg(target_os = "windows")]
fn register_windows_dll_dir(dir: &Path) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn AddDllDirectory(NewDirectory: *const u16) -> *mut c_void;
    }
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = AddDllDirectory(wide.as_ptr());
    }
}

fn candidate_rocm_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for env_key in ["HIP_PATH", "ROCM_PATH"] {
        if let Ok(val) = std::env::var(env_key) {
            let p = PathBuf::from(val.trim());
            #[cfg(target_os = "windows")]
            dirs.push(p.join("bin"));
            #[cfg(not(target_os = "windows"))]
            {
                dirs.push(p.join("lib"));
                dirs.push(p.join("lib64"));
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let amd_root = Path::new(r"C:\Program Files\AMD\ROCm");
        if let Ok(rd) = std::fs::read_dir(amd_root) {
            let mut ver_dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            ver_dirs.sort();
            ver_dirs.reverse();
            for vd in ver_dirs {
                dirs.push(vd.join("bin"));
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        for d in [
            "/opt/rocm/lib",
            "/opt/rocm/lib64",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib64",
        ] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs
}

fn open_hip_and_rtc_libs() -> Option<(Library, Library, Vec<Library>)> {
    #[cfg(target_os = "windows")]
    {
        for dir in candidate_rocm_dirs() {
            if !dir.is_dir() {
                continue;
            }
            register_windows_dll_dir(&dir);
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut hip_cands = Vec::new();
            let mut rtc_cands = Vec::new();
            let mut helper_cands = Vec::new();
            for ent in rd.flatten() {
                let p = ent.path();
                let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let low = name.to_ascii_lowercase();
                if !low.ends_with(".dll") {
                    continue;
                }
                if low.starts_with("amdhip64") {
                    hip_cands.push(p);
                } else if low.starts_with("hiprtc") && !low.contains("builtins") {
                    rtc_cands.push(p);
                } else if low.starts_with("amd_comgr") || low.starts_with("hiprtc-builtins") {
                    helper_cands.push(p);
                }
            }
            hip_cands.sort();
            hip_cands.reverse();
            rtc_cands.sort();
            rtc_cands.reverse();

            if hip_cands.is_empty() || rtc_cands.is_empty() {
                continue;
            }
            let mut helpers = Vec::new();
            for hp in helper_cands {
                if let Some(hlib) = load_lib_path(&hp) {
                    helpers.push(hlib);
                }
            }
            if let Some(hip_lib) = hip_cands.iter().find_map(|p| load_lib_path(p)) {
                if let Some(rtc_lib) = rtc_cands.iter().find_map(|p| load_lib_path(p)) {
                    return Some((hip_lib, rtc_lib, helpers));
                }
            }
        }

        let hip_names = ["amdhip64_7.dll", "amdhip64_6.dll", "amdhip64.dll"];
        let rtc_names = [
            "hiprtc0702.dll",
            "hiprtc0701.dll",
            "hiprtc0700.dll",
            "hiprtc0604.dll",
            "hiprtc0602.dll",
            "hiprtc.dll",
        ];
        let hip_lib = hip_names.iter().find_map(|n| unsafe { Library::new(n) }.ok())?;
        let rtc_lib = rtc_names.iter().find_map(|n| unsafe { Library::new(n) }.ok())?;
        Some((hip_lib, rtc_lib, Vec::new()))
    }

    #[cfg(not(target_os = "windows"))]
    {
        let hip_names = [
            "libamdhip64.so.7",
            "libamdhip64.so.6",
            "libamdhip64.so.5",
            "libamdhip64.so",
        ];
        let rtc_names = [
            "libhiprtc.so.7",
            "libhiprtc.so.6",
            "libhiprtc.so.5",
            "libhiprtc.so",
        ];
        let helper_names = [
            "libamd_comgr.so.3",
            "libamd_comgr.so.2",
            "libhiprtc-builtins.so.7",
            "libhiprtc-builtins.so.6",
        ];

        let mut helpers = Vec::new();
        for dir in candidate_rocm_dirs() {
            if !dir.is_dir() {
                continue;
            }
            for hn in helper_names {
                let hp = dir.join(hn);
                if hp.is_file() {
                    if let Some(h) = load_helper_lib_path(&hp) {
                        helpers.push(h);
                    }
                }
            }
            let hip_opt = hip_names
                .iter()
                .map(|n| dir.join(n))
                .filter(|p| p.is_file())
                .find_map(|p| load_lib_path(&p));
            let rtc_opt = rtc_names
                .iter()
                .map(|n| dir.join(n))
                .filter(|p| p.is_file())
                .find_map(|p| load_lib_path(&p));
            if let (Some(h), Some(r)) = (hip_opt, rtc_opt) {
                return Some((h, r, helpers));
            }
        }

        let hip_lib = hip_names.iter().find_map(|n| unsafe { Library::new(n) }.ok())?;
        let rtc_lib = rtc_names.iter().find_map(|n| unsafe { Library::new(n) }.ok())?;
        Some((hip_lib, rtc_lib, helpers))
    }
}

impl HipApi {
    fn load() -> Option<Self> {
        let (hip_lib, rtc_lib, helpers) = open_hip_and_rtc_libs()?;
        unsafe {
            Some(Self {
                hip_init: load_sym(&hip_lib, &[b"hipInit\0"])?,
                hip_get_device_count: load_sym(&hip_lib, &[b"hipGetDeviceCount\0"])?,
                hip_set_device: load_sym(&hip_lib, &[b"hipSetDevice\0"])?,
                hip_device_get: load_sym(&hip_lib, &[b"hipDeviceGet\0"])?,
                hip_device_get_name: load_sym(&hip_lib, &[b"hipDeviceGetName\0"])?,
                hip_mem_get_info: load_sym(&hip_lib, &[b"hipMemGetInfo\0"]),
                hip_malloc: load_sym(&hip_lib, &[b"hipMalloc\0"])?,
                hip_free: load_sym(&hip_lib, &[b"hipFree\0"])?,
                hip_memcpy_htod: load_sym(&hip_lib, &[b"hipMemcpyHtoD\0"])?,
                hip_memcpy_dtoh: load_sym(&hip_lib, &[b"hipMemcpyDtoH\0"])?,
                hip_module_load_data: load_sym(&hip_lib, &[b"hipModuleLoadData\0"])?,
                hip_module_unload: load_sym(&hip_lib, &[b"hipModuleUnload\0"])?,
                hip_module_get_function: load_sym(&hip_lib, &[b"hipModuleGetFunction\0"])?,
                hip_module_launch_kernel: load_sym(&hip_lib, &[b"hipModuleLaunchKernel\0"])?,
                hip_device_synchronize: load_sym(&hip_lib, &[b"hipDeviceSynchronize\0"])?,
                hiprtc_create_program: load_sym(&rtc_lib, &[b"hiprtcCreateProgram\0"])?,
                hiprtc_destroy_program: load_sym(&rtc_lib, &[b"hiprtcDestroyProgram\0"])?,
                hiprtc_compile_program: load_sym(&rtc_lib, &[b"hiprtcCompileProgram\0"])?,
                hiprtc_get_code_size: load_sym(&rtc_lib, &[b"hiprtcGetCodeSize\0"])?,
                hiprtc_get_code: load_sym(&rtc_lib, &[b"hiprtcGetCode\0"])?,
                _helper_libs: helpers,
                _rtc_lib: rtc_lib,
                _hip_lib: hip_lib,
            })
        }
    }

    fn compile_hsaco(&self) -> Option<Vec<u8>> {
        unsafe {
            let src = CString::new(KERNELS_CU).ok()?;
            let name = CString::new("kernels.cu").ok()?;
            let mut prog: *mut c_void = ptr::null_mut();
            if (self.hiprtc_create_program)(
                &mut prog,
                src.as_ptr(),
                name.as_ptr(),
                0,
                ptr::null(),
                ptr::null(),
            ) != 0
                || prog.is_null()
            {
                return None;
            }
            let rc = (self.hiprtc_compile_program)(prog, 0, ptr::null());
            if rc != 0 {
                let _ = (self.hiprtc_destroy_program)(&mut prog);
                return None;
            }
            let mut code_sz: usize = 0;
            if (self.hiprtc_get_code_size)(prog, &mut code_sz) != 0 || code_sz == 0 {
                let _ = (self.hiprtc_destroy_program)(&mut prog);
                return None;
            }
            let mut code = vec![0u8; code_sz];
            if (self.hiprtc_get_code)(prog, code.as_mut_ptr().cast()) != 0 {
                let _ = (self.hiprtc_destroy_program)(&mut prog);
                return None;
            }
            let _ = (self.hiprtc_destroy_program)(&mut prog);
            Some(code)
        }
    }
}

pub struct RocmEngine {
    api: HipApi,
    ordinal: c_int,
    module: *mut c_void,
    fn_earley: *mut c_void,
    fn_cyk: *mut c_void,
    fn_norm_sat: *mut c_void,
    pub device_name: String,
    pub total_mem_bytes: usize,
    pub max_dispatch_bytes: usize,
}

// SAFETY: HIP 런타임은 스레드 안전하며, 매 디스패치 진입 시 `hipSetDevice(self.ordinal)` 로
// 호출 스레드의 활성 디바이스를 고정한다.
unsafe impl Send for RocmEngine {}
unsafe impl Sync for RocmEngine {}

struct HipBuf<'a> {
    api: &'a HipApi,
    dptr: *mut c_void,
}

impl<'a> HipBuf<'a> {
    fn alloc(api: &'a HipApi, byte_len: usize) -> Result<Self, String> {
        let sz = byte_len.max(4);
        let mut dptr: *mut c_void = ptr::null_mut();
        let rc = unsafe { (api.hip_malloc)(&mut dptr, sz) };
        if rc != 0 || dptr.is_null() {
            return Err(format!("hipMalloc({sz}) failed: rc={rc}"));
        }
        Ok(Self { api, dptr })
    }

    fn alloc_upload(api: &'a HipApi, bytes: &[u8]) -> Result<Self, String> {
        let buf = Self::alloc(api, bytes.len())?;
        if !bytes.is_empty() {
            let rc = unsafe { (api.hip_memcpy_htod)(buf.dptr, bytes.as_ptr().cast(), bytes.len()) };
            if rc != 0 {
                return Err(format!("hipMemcpyHtoD({}) failed: rc={rc}", bytes.len()));
            }
        }
        Ok(buf)
    }

    fn download_u32(&self, word_count: usize) -> Result<Vec<u32>, String> {
        let mut out = vec![0u32; word_count];
        let byte_len = word_count * 4;
        if byte_len > 0 {
            let rc = unsafe {
                (self.api.hip_memcpy_dtoh)(out.as_mut_ptr().cast(), self.dptr, byte_len)
            };
            if rc != 0 {
                return Err(format!("hipMemcpyDtoH({byte_len}) failed: rc={rc}"));
            }
        }
        Ok(out)
    }
}

impl Drop for HipBuf<'_> {
    fn drop(&mut self) {
        if !self.dptr.is_null() {
            unsafe {
                let _ = (self.api.hip_free)(self.dptr);
            }
        }
    }
}

impl RocmEngine {
    pub fn try_new() -> Option<Self> {
        #[cfg(not(target_pointer_width = "64"))]
        {
            return None;
        }
        #[cfg(target_pointer_width = "64")]
        {
            let api = HipApi::load()?;
            unsafe {
                if (api.hip_init)(0) != 0 {
                    return None;
                }
                let mut count: c_int = 0;
                if (api.hip_get_device_count)(&mut count) != 0 || count <= 0 {
                    return None;
                }
                let ordinal: c_int = std::env::var("KLAW_ROCM_DEVICE")
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                if ordinal < 0 || ordinal >= count {
                    return None;
                }
                if (api.hip_set_device)(ordinal) != 0 {
                    return None;
                }
                let mut dev: c_int = 0;
                if (api.hip_device_get)(&mut dev, ordinal) != 0 {
                    return None;
                }
                let mut name_buf = [0 as c_char; 256];
                let device_name = if (api.hip_device_get_name)(name_buf.as_mut_ptr(), 255, dev) == 0
                {
                    CStr::from_ptr(name_buf.as_ptr())
                        .to_string_lossy()
                        .trim()
                        .to_string()
                } else {
                    format!("ROCm Device #{ordinal}")
                };

                let hsaco = api.compile_hsaco()?;
                let mut module: *mut c_void = ptr::null_mut();
                if (api.hip_module_load_data)(&mut module, hsaco.as_ptr().cast()) != 0
                    || module.is_null()
                {
                    return None;
                }

                let mut fn_earley: *mut c_void = ptr::null_mut();
                let mut fn_cyk: *mut c_void = ptr::null_mut();
                let mut fn_norm_sat: *mut c_void = ptr::null_mut();
                let ok_fns = (api.hip_module_get_function)(
                    &mut fn_earley,
                    module,
                    b"earley_main\0".as_ptr().cast(),
                ) == 0
                    && (api.hip_module_get_function)(
                        &mut fn_cyk,
                        module,
                        b"cyk_main\0".as_ptr().cast(),
                    ) == 0
                    && (api.hip_module_get_function)(
                        &mut fn_norm_sat,
                        module,
                        b"norm_sat_main\0".as_ptr().cast(),
                    ) == 0;

                if !ok_fns || fn_earley.is_null() || fn_cyk.is_null() || fn_norm_sat.is_null() {
                    let _ = (api.hip_module_unload)(module);
                    return None;
                }

                let mut free_mem: usize = 0;
                let mut total_mem: usize = 0;
                if let Some(mem_info) = api.hip_mem_get_info {
                    let _ = mem_info(&mut free_mem, &mut total_mem);
                }
                let safe_vram = if free_mem > 0 {
                    (free_mem / 4).max(16 * 1024 * 1024)
                } else {
                    DEFAULT_DISPATCH_VRAM_CAP_BYTES
                };
                let max_dispatch_bytes = safe_vram.min(DEFAULT_DISPATCH_VRAM_CAP_BYTES);

                Some(Self {
                    api,
                    ordinal,
                    module,
                    fn_earley,
                    fn_cyk,
                    fn_norm_sat,
                    device_name,
                    total_mem_bytes: total_mem,
                    max_dispatch_bytes,
                })
            }
        }
    }

    #[inline]
    fn bind_thread(&self) -> Result<(), String> {
        let rc = unsafe { (self.api.hip_set_device)(self.ordinal) };
        if rc != 0 {
            Err(format!("hipSetDevice({}) failed: rc={rc}", self.ordinal))
        } else {
            Ok(())
        }
    }

    pub fn run_earley(
        &self,
        params_bytes: &[u8],
        gram_words: &[u32],
        lens: &[u32],
        pos_words: &[u32],
        count: u32,
        chart_words_len: usize,
        comp_words_len: usize,
    ) -> Result<(Vec<u32>, Vec<u32>, Vec<u32>), String> {
        self.bind_thread()?;
        let d_params = HipBuf::alloc_upload(&self.api, params_bytes)?;
        let d_gram = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(gram_words))?;
        let d_lens = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(lens))?;
        let d_pos = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(pos_words))?;
        let d_meta = HipBuf::alloc(&self.api, (count as usize) * 4)?;
        let d_chart = HipBuf::alloc(&self.api, chart_words_len * 4)?;
        let d_comp = HipBuf::alloc(&self.api, comp_words_len * 4)?;

        let mut p0 = d_params.dptr;
        let mut p1 = d_gram.dptr;
        let mut p2 = d_lens.dptr;
        let mut p3 = d_pos.dptr;
        let mut p4 = d_meta.dptr;
        let mut p5 = d_chart.dptr;
        let mut p6 = d_comp.dptr;
        let mut kargs: [*mut c_void; 7] = [
            (&mut p0 as *mut *mut c_void).cast(),
            (&mut p1 as *mut *mut c_void).cast(),
            (&mut p2 as *mut *mut c_void).cast(),
            (&mut p3 as *mut *mut c_void).cast(),
            (&mut p4 as *mut *mut c_void).cast(),
            (&mut p5 as *mut *mut c_void).cast(),
            (&mut p6 as *mut *mut c_void).cast(),
        ];

        let rc = unsafe {
            (self.api.hip_module_launch_kernel)(
                self.fn_earley,
                count,
                1,
                1,
                64,
                1,
                1,
                0,
                ptr::null_mut(),
                kargs.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!("hipModuleLaunchKernel(earley_main) failed: rc={rc}"));
        }
        let sync_rc = unsafe { (self.api.hip_device_synchronize)() };
        if sync_rc != 0 {
            return Err(format!(
                "hipDeviceSynchronize(earley_main) failed: rc={sync_rc}"
            ));
        }

        let meta = d_meta.download_u32(count as usize)?;
        let chart = d_chart.download_u32(chart_words_len)?;
        let comp = d_comp.download_u32(comp_words_len)?;
        Ok((meta, chart, comp))
    }

    pub fn run_cyk(
        &self,
        params_bytes: &[u8],
        lens: &[u32],
        units: &[u32],
        count: u32,
    ) -> Result<Vec<u32>, String> {
        self.bind_thread()?;
        let d_params = HipBuf::alloc_upload(&self.api, params_bytes)?;
        let d_lens = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(lens))?;
        let d_units = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(units))?;
        let d_ok = HipBuf::alloc(&self.api, (count as usize) * 4)?;
        let d_dummy_chart = HipBuf::alloc(&self.api, 16)?;

        let mut p0 = d_params.dptr;
        let mut p1 = d_lens.dptr;
        let mut p2 = d_units.dptr;
        let mut p3 = d_ok.dptr;
        let mut p4 = d_dummy_chart.dptr;
        let mut kargs: [*mut c_void; 5] = [
            (&mut p0 as *mut *mut c_void).cast(),
            (&mut p1 as *mut *mut c_void).cast(),
            (&mut p2 as *mut *mut c_void).cast(),
            (&mut p3 as *mut *mut c_void).cast(),
            (&mut p4 as *mut *mut c_void).cast(),
        ];

        let rc = unsafe {
            (self.api.hip_module_launch_kernel)(
                self.fn_cyk,
                count,
                1,
                1,
                64,
                1,
                1,
                0,
                ptr::null_mut(),
                kargs.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!("hipModuleLaunchKernel(cyk_main) failed: rc={rc}"));
        }
        let sync_rc = unsafe { (self.api.hip_device_synchronize)() };
        if sync_rc != 0 {
            return Err(format!("hipDeviceSynchronize(cyk_main) failed: rc={sync_rc}"));
        }
        d_ok.download_u32(count as usize)
    }

    pub fn run_norm_sat(
        &self,
        params_bytes: &[u8],
        prob_meta: &[u32],
        clause_masks: &[u32],
        count: u32,
    ) -> Result<Vec<u32>, String> {
        self.bind_thread()?;
        let d_params = HipBuf::alloc_upload(&self.api, params_bytes)?;
        let d_meta = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(prob_meta))?;
        let d_clauses = HipBuf::alloc_upload(&self.api, bytemuck::cast_slice(clause_masks))?;
        let d_out = HipBuf::alloc(&self.api, (count as usize) * 16)?;

        let mut p0 = d_params.dptr;
        let mut p1 = d_meta.dptr;
        let mut p2 = d_clauses.dptr;
        let mut p3 = d_out.dptr;
        let mut kargs: [*mut c_void; 4] = [
            (&mut p0 as *mut *mut c_void).cast(),
            (&mut p1 as *mut *mut c_void).cast(),
            (&mut p2 as *mut *mut c_void).cast(),
            (&mut p3 as *mut *mut c_void).cast(),
        ];

        let rc = unsafe {
            (self.api.hip_module_launch_kernel)(
                self.fn_norm_sat,
                count,
                1,
                1,
                64,
                1,
                1,
                0,
                ptr::null_mut(),
                kargs.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!(
                "hipModuleLaunchKernel(norm_sat_main) failed: rc={rc}"
            ));
        }
        let sync_rc = unsafe { (self.api.hip_device_synchronize)() };
        if sync_rc != 0 {
            return Err(format!(
                "hipDeviceSynchronize(norm_sat_main) failed: rc={sync_rc}"
            ));
        }
        d_out.download_u32((count as usize) * 4)
    }
}

impl Drop for RocmEngine {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.hip_set_device)(self.ordinal);
            if !self.module.is_null() {
                let _ = (self.api.hip_module_unload)(self.module);
                self.module = ptr::null_mut();
            }
        }
    }
}
