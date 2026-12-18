//! NVIDIA CUDA Driver API (`libcuda.so.1` / `nvcuda.dll`) 및 선택적 NVRTC(`libnvrtc`) 동적 바인딩 백엔드.
//!
//! - 빌드 시점 CUDA Toolkit(`nvcc`, 헤더, 링크 라이브러리) 의존성 0건.
//! - 런타임에 드라이버만 존재하면 내장 PTX(`shaders/kernels.ptx`)를 `cuModuleLoadData` 로 즉시 JIT 로드하며,
//!   `KLAW_CUDA_PREFER_NVRTC=1` 이고 `libnvrtc` 가 존재하면 `shaders/kernels.cu` 를 현재 GPU `sm_XX` 타깃으로 컴파일한다.
//! - 멀티스레드(`rayon` 등) 호출 시 매 디스패치마다 `cuCtxSetCurrent` 로 프라이머리 컨텍스트를 바인딩하고,
//!   RAII 디바이스 버퍼(`CudaBuf`)로 조기 오류 시에도 VRAM 누수를 원천 차단한다.

use crate::device::DEFAULT_DISPATCH_VRAM_CAP_BYTES;
use core::ffi::{c_char, c_int, c_uint, c_void};
use libloading::Library;
use std::ffi::{CStr, CString};
use std::ptr;

const KERNELS_PTX: &str = include_str!("../shaders/kernels.ptx");
const KERNELS_CU: &str = include_str!("../shaders/kernels.cu");

const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR: c_int = 75;
const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR: c_int = 76;

type CuInitFn = unsafe extern "system" fn(c_uint) -> c_int;
type CuDeviceGetCountFn = unsafe extern "system" fn(*mut c_int) -> c_int;
type CuDeviceGetFn = unsafe extern "system" fn(*mut c_int, c_int) -> c_int;
type CuDeviceGetNameFn = unsafe extern "system" fn(*mut c_char, c_int, c_int) -> c_int;
type CuDeviceGetAttributeFn = unsafe extern "system" fn(*mut c_int, c_int, c_int) -> c_int;
type CuDeviceTotalMemFn = unsafe extern "system" fn(*mut usize, c_int) -> c_int;
type CuDevicePrimaryCtxRetainFn = unsafe extern "system" fn(*mut *mut c_void, c_int) -> c_int;
type CuDevicePrimaryCtxReleaseFn = unsafe extern "system" fn(c_int) -> c_int;
type CuCtxSetCurrentFn = unsafe extern "system" fn(*mut c_void) -> c_int;
type CuMemGetInfoFn = unsafe extern "system" fn(*mut usize, *mut usize) -> c_int;
type CuModuleLoadDataFn = unsafe extern "system" fn(*mut *mut c_void, *const c_void) -> c_int;
type CuModuleUnloadFn = unsafe extern "system" fn(*mut c_void) -> c_int;
type CuModuleGetFunctionFn =
    unsafe extern "system" fn(*mut *mut c_void, *mut c_void, *const c_char) -> c_int;
type CuMemAllocFn = unsafe extern "system" fn(*mut u64, usize) -> c_int;
type CuMemFreeFn = unsafe extern "system" fn(u64) -> c_int;
type CuMemcpyHtoDFn = unsafe extern "system" fn(u64, *const c_void, usize) -> c_int;
type CuMemcpyDtoHFn = unsafe extern "system" fn(*mut c_void, u64, usize) -> c_int;
type CuLaunchKernelFn = unsafe extern "system" fn(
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
type CuCtxSynchronizeFn = unsafe extern "system" fn() -> c_int;

type NvrtcCreateProgramFn = unsafe extern "system" fn(
    *mut *mut c_void,
    *const c_char,
    *const c_char,
    c_int,
    *const *const c_char,
    *const *const c_char,
) -> c_int;
type NvrtcDestroyProgramFn = unsafe extern "system" fn(*mut *mut c_void) -> c_int;
type NvrtcCompileProgramFn =
    unsafe extern "system" fn(*mut c_void, c_int, *const *const c_char) -> c_int;
type NvrtcGetPtxSizeFn = unsafe extern "system" fn(*mut c_void, *mut usize) -> c_int;
type NvrtcGetPtxFn = unsafe extern "system" fn(*mut c_void, *mut c_char) -> c_int;

struct CudaApi {
    _lib: Library,
    cu_init: CuInitFn,
    cu_device_get_count: CuDeviceGetCountFn,
    cu_device_get: CuDeviceGetFn,
    cu_device_get_name: CuDeviceGetNameFn,
    cu_device_get_attribute: CuDeviceGetAttributeFn,
    cu_device_total_mem: CuDeviceTotalMemFn,
    cu_device_primary_ctx_retain: CuDevicePrimaryCtxRetainFn,
    cu_device_primary_ctx_release: CuDevicePrimaryCtxReleaseFn,
    cu_ctx_set_current: CuCtxSetCurrentFn,
    cu_mem_get_info: Option<CuMemGetInfoFn>,
    cu_module_load_data: CuModuleLoadDataFn,
    cu_module_unload: CuModuleUnloadFn,
    cu_module_get_function: CuModuleGetFunctionFn,
    cu_mem_alloc: CuMemAllocFn,
    cu_mem_free: CuMemFreeFn,
    cu_memcpy_htod: CuMemcpyHtoDFn,
    cu_memcpy_dtoh: CuMemcpyDtoHFn,
    cu_launch_kernel: CuLaunchKernelFn,
    cu_ctx_synchronize: CuCtxSynchronizeFn,
}

unsafe fn load_sym<T: Copy>(lib: &Library, names: &[&[u8]]) -> Option<T> {
    for name in names {
        if let Ok(sym) = lib.get::<T>(name) {
            return Some(*sym);
        }
    }
    None
}

fn open_cuda_driver_lib() -> Option<Library> {
    #[cfg(target_os = "windows")]
    let candidates = ["nvcuda.dll"];
    #[cfg(not(target_os = "windows"))]
    let candidates = [
        "libcuda.so.1",
        "libcuda.so",
        "/usr/lib/x86_64-linux-gnu/libcuda.so.1",
        "/usr/lib64/libcuda.so.1",
        "/usr/lib/wsl/lib/libcuda.so.1",
    ];

    for name in candidates {
        if let Ok(lib) = unsafe { Library::new(name) } {
            return Some(lib);
        }
    }
    None
}

fn open_nvrtc_lib() -> Option<Library> {
    #[cfg(target_os = "windows")]
    let candidates = ["nvrtc64_120_0.dll", "nvrtc64_112_0.dll", "nvrtc.dll"];
    #[cfg(not(target_os = "windows"))]
    let candidates = [
        "libnvrtc.so.12",
        "libnvrtc.so.11.2",
        "libnvrtc.so.11",
        "libnvrtc.so",
    ];

    for name in candidates {
        if let Ok(lib) = unsafe { Library::new(name) } {
            return Some(lib);
        }
    }
    None
}

fn try_compile_ptx_nvrtc(major: i32, minor: i32) -> Option<CString> {
    let lib = open_nvrtc_lib()?;
    unsafe {
        let create: NvrtcCreateProgramFn = load_sym(&lib, &[b"nvrtcCreateProgram\0"])?;
        let destroy: NvrtcDestroyProgramFn = load_sym(&lib, &[b"nvrtcDestroyProgram\0"])?;
        let compile: NvrtcCompileProgramFn = load_sym(&lib, &[b"nvrtcCompileProgram\0"])?;
        let get_size: NvrtcGetPtxSizeFn = load_sym(&lib, &[b"nvrtcGetPTXSize\0"])?;
        let get_ptx: NvrtcGetPtxFn = load_sym(&lib, &[b"nvrtcGetPTX\0"])?;

        let src = CString::new(KERNELS_CU).ok()?;
        let name = CString::new("kernels.cu").ok()?;
        let mut prog: *mut c_void = ptr::null_mut();
        if create(&mut prog, src.as_ptr(), name.as_ptr(), 0, ptr::null(), ptr::null()) != 0 {
            return None;
        }
        let sm = (major.max(5) * 10 + minor.max(0)).min(90);
        let arch_opt = CString::new(format!("--gpu-architecture=compute_{sm}")).ok()?;
        let opts = [arch_opt.as_ptr()];
        let rc = compile(prog, 1, opts.as_ptr());
        if rc != 0 {
            let _ = destroy(&mut prog);
            return None;
        }
        let mut sz: usize = 0;
        if get_size(prog, &mut sz) != 0 || sz <= 1 {
            let _ = destroy(&mut prog);
            return None;
        }
        let mut buf = vec![0u8; sz];
        if get_ptx(prog, buf.as_mut_ptr().cast()) != 0 {
            let _ = destroy(&mut prog);
            return None;
        }
        let _ = destroy(&mut prog);
        if buf.last() == Some(&0) {
            buf.pop();
        }
        CString::new(buf).ok()
    }
}

impl CudaApi {
    fn load() -> Option<Self> {
        let lib = open_cuda_driver_lib()?;
        unsafe {
            Some(Self {
                cu_init: load_sym(&lib, &[b"cuInit\0"])?,
                cu_device_get_count: load_sym(&lib, &[b"cuDeviceGetCount\0"])?,
                cu_device_get: load_sym(&lib, &[b"cuDeviceGet\0"])?,
                cu_device_get_name: load_sym(&lib, &[b"cuDeviceGetName\0"])?,
                cu_device_get_attribute: load_sym(&lib, &[b"cuDeviceGetAttribute\0"])?,
                cu_device_total_mem: load_sym(
                    &lib,
                    &[b"cuDeviceTotalMem_v2\0", b"cuDeviceTotalMem\0"],
                )?,
                cu_device_primary_ctx_retain: load_sym(&lib, &[b"cuDevicePrimaryCtxRetain\0"])?,
                cu_device_primary_ctx_release: load_sym(
                    &lib,
                    &[
                        b"cuDevicePrimaryCtxRelease_v2\0",
                        b"cuDevicePrimaryCtxRelease\0",
                    ],
                )?,
                cu_ctx_set_current: load_sym(&lib, &[b"cuCtxSetCurrent\0"])?,
                cu_mem_get_info: load_sym(&lib, &[b"cuMemGetInfo_v2\0", b"cuMemGetInfo\0"]),
                cu_module_load_data: load_sym(&lib, &[b"cuModuleLoadData\0"])?,
                cu_module_unload: load_sym(&lib, &[b"cuModuleUnload\0"])?,
                cu_module_get_function: load_sym(&lib, &[b"cuModuleGetFunction\0"])?,
                cu_mem_alloc: load_sym(&lib, &[b"cuMemAlloc_v2\0", b"cuMemAlloc\0"])?,
                cu_mem_free: load_sym(&lib, &[b"cuMemFree_v2\0", b"cuMemFree\0"])?,
                cu_memcpy_htod: load_sym(&lib, &[b"cuMemcpyHtoD_v2\0", b"cuMemcpyHtoD\0"])?,
                cu_memcpy_dtoh: load_sym(&lib, &[b"cuMemcpyDtoH_v2\0", b"cuMemcpyDtoH\0"])?,
                cu_launch_kernel: load_sym(&lib, &[b"cuLaunchKernel\0"])?,
                cu_ctx_synchronize: load_sym(&lib, &[b"cuCtxSynchronize\0"])?,
                _lib: lib,
            })
        }
    }
}

pub struct CudaEngine {
    api: CudaApi,
    device: c_int,
    ctx: *mut c_void,
    module: *mut c_void,
    fn_earley: *mut c_void,
    fn_cyk: *mut c_void,
    fn_norm_sat: *mut c_void,
    pub device_name: String,
    pub arch_label: String,
    pub total_mem_bytes: usize,
    pub max_dispatch_bytes: usize,
}

// SAFETY: CUDA Driver API 는 스레드 안전하며, 매 디스패치 진입 시 `cuCtxSetCurrent(self.ctx)` 로
// 호출 스레드에 프라이머리 컨텍스트를 명시 바인딩한다.
unsafe impl Send for CudaEngine {}
unsafe impl Sync for CudaEngine {}

struct CudaBuf<'a> {
    api: &'a CudaApi,
    dptr: u64,
}

impl<'a> CudaBuf<'a> {
    fn alloc(api: &'a CudaApi, byte_len: usize) -> Result<Self, String> {
        let sz = byte_len.max(4);
        let mut dptr: u64 = 0;
        let rc = unsafe { (api.cu_mem_alloc)(&mut dptr, sz) };
        if rc != 0 || dptr == 0 {
            return Err(format!("cuMemAlloc({sz}) failed: rc={rc}"));
        }
        Ok(Self { api, dptr })
    }

    fn alloc_upload(api: &'a CudaApi, bytes: &[u8]) -> Result<Self, String> {
        let buf = Self::alloc(api, bytes.len())?;
        if !bytes.is_empty() {
            let rc = unsafe { (api.cu_memcpy_htod)(buf.dptr, bytes.as_ptr().cast(), bytes.len()) };
            if rc != 0 {
                return Err(format!("cuMemcpyHtoD({}) failed: rc={rc}", bytes.len()));
            }
        }
        Ok(buf)
    }

    fn download_u32(&self, word_count: usize) -> Result<Vec<u32>, String> {
        let mut out = vec![0u32; word_count];
        let byte_len = word_count * 4;
        if byte_len > 0 {
            let rc = unsafe {
                (self.api.cu_memcpy_dtoh)(out.as_mut_ptr().cast(), self.dptr, byte_len)
            };
            if rc != 0 {
                return Err(format!("cuMemcpyDtoH({byte_len}) failed: rc={rc}"));
            }
        }
        Ok(out)
    }
}

impl Drop for CudaBuf<'_> {
    fn drop(&mut self) {
        if self.dptr != 0 {
            unsafe {
                let _ = (self.api.cu_mem_free)(self.dptr);
            }
        }
    }
}

impl CudaEngine {
    pub fn try_new() -> Option<Self> {
        #[cfg(not(target_pointer_width = "64"))]
        {
            return None;
        }
        #[cfg(target_pointer_width = "64")]
        {
            let api = CudaApi::load()?;
            unsafe {
                if (api.cu_init)(0) != 0 {
                    return None;
                }
                let mut count: c_int = 0;
                if (api.cu_device_get_count)(&mut count) != 0 || count <= 0 {
                    return None;
                }
                let req_ord: c_int = std::env::var("KLAW_CUDA_DEVICE")
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                if req_ord < 0 || req_ord >= count {
                    return None;
                }
                let mut device: c_int = 0;
                if (api.cu_device_get)(&mut device, req_ord) != 0 {
                    return None;
                }

                let mut major: c_int = 5;
                let mut minor: c_int = 0;
                let _ = (api.cu_device_get_attribute)(
                    &mut major,
                    CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR,
                    device,
                );
                let _ = (api.cu_device_get_attribute)(
                    &mut minor,
                    CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR,
                    device,
                );
                if major < 5 {
                    return None;
                }

                let mut name_buf = [0 as c_char; 256];
                let device_name = if (api.cu_device_get_name)(name_buf.as_mut_ptr(), 255, device) == 0
                {
                    CStr::from_ptr(name_buf.as_ptr())
                        .to_string_lossy()
                        .trim()
                        .to_string()
                } else {
                    format!("CUDA Device #{req_ord}")
                };

                let mut total_mem: usize = 0;
                let _ = (api.cu_device_total_mem)(&mut total_mem, device);

                let mut ctx: *mut c_void = ptr::null_mut();
                if (api.cu_device_primary_ctx_retain)(&mut ctx, device) != 0 || ctx.is_null() {
                    return None;
                }
                if (api.cu_ctx_set_current)(ctx) != 0 {
                    let _ = (api.cu_device_primary_ctx_release)(device);
                    return None;
                }

                let prefer_nvrtc =
                    std::env::var("KLAW_CUDA_PREFER_NVRTC").ok().as_deref() == Some("1");
                let embedded_ptx = CString::new(KERNELS_PTX).ok()?;
                let mut module: *mut c_void = ptr::null_mut();

                let loaded = if prefer_nvrtc {
                    if let Some(nv_ptx) = try_compile_ptx_nvrtc(major, minor) {
                        (api.cu_module_load_data)(&mut module, nv_ptx.as_ptr().cast()) == 0
                    } else {
                        (api.cu_module_load_data)(&mut module, embedded_ptx.as_ptr().cast()) == 0
                    }
                } else if (api.cu_module_load_data)(&mut module, embedded_ptx.as_ptr().cast()) == 0 {
                    true
                } else if let Some(nv_ptx) = try_compile_ptx_nvrtc(major, minor) {
                    (api.cu_module_load_data)(&mut module, nv_ptx.as_ptr().cast()) == 0
                } else {
                    false
                };

                if !loaded || module.is_null() {
                    let _ = (api.cu_device_primary_ctx_release)(device);
                    return None;
                }

                let mut fn_earley: *mut c_void = ptr::null_mut();
                let mut fn_cyk: *mut c_void = ptr::null_mut();
                let mut fn_norm_sat: *mut c_void = ptr::null_mut();
                let ok_fns = (api.cu_module_get_function)(
                    &mut fn_earley,
                    module,
                    b"earley_main\0".as_ptr().cast(),
                ) == 0
                    && (api.cu_module_get_function)(
                        &mut fn_cyk,
                        module,
                        b"cyk_main\0".as_ptr().cast(),
                    ) == 0
                    && (api.cu_module_get_function)(
                        &mut fn_norm_sat,
                        module,
                        b"norm_sat_main\0".as_ptr().cast(),
                    ) == 0;

                if !ok_fns || fn_earley.is_null() || fn_cyk.is_null() || fn_norm_sat.is_null() {
                    let _ = (api.cu_module_unload)(module);
                    let _ = (api.cu_device_primary_ctx_release)(device);
                    return None;
                }

                let mut free_mem = total_mem;
                if let Some(mem_info) = api.cu_mem_get_info {
                    let mut f = 0usize;
                    let mut t = 0usize;
                    if mem_info(&mut f, &mut t) == 0 && f > 0 {
                        free_mem = f;
                    }
                }
                let safe_vram = if free_mem > 0 {
                    (free_mem / 4).max(16 * 1024 * 1024)
                } else {
                    DEFAULT_DISPATCH_VRAM_CAP_BYTES
                };
                let max_dispatch_bytes = safe_vram.min(DEFAULT_DISPATCH_VRAM_CAP_BYTES);

                Some(Self {
                    api,
                    device,
                    ctx,
                    module,
                    fn_earley,
                    fn_cyk,
                    fn_norm_sat,
                    device_name,
                    arch_label: format!("sm_{major}{minor}"),
                    total_mem_bytes: total_mem,
                    max_dispatch_bytes,
                })
            }
        }
    }

    #[inline]
    fn bind_thread(&self) -> Result<(), String> {
        let rc = unsafe { (self.api.cu_ctx_set_current)(self.ctx) };
        if rc != 0 {
            Err(format!("cuCtxSetCurrent failed: rc={rc}"))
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
        let d_params = CudaBuf::alloc_upload(&self.api, params_bytes)?;
        let d_gram = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(gram_words))?;
        let d_lens = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(lens))?;
        let d_pos = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(pos_words))?;
        let d_meta = CudaBuf::alloc(&self.api, (count as usize) * 4)?;
        let d_chart = CudaBuf::alloc(&self.api, chart_words_len * 4)?;
        let d_comp = CudaBuf::alloc(&self.api, comp_words_len * 4)?;

        let mut p0 = d_params.dptr;
        let mut p1 = d_gram.dptr;
        let mut p2 = d_lens.dptr;
        let mut p3 = d_pos.dptr;
        let mut p4 = d_meta.dptr;
        let mut p5 = d_chart.dptr;
        let mut p6 = d_comp.dptr;
        let mut kargs: [*mut c_void; 7] = [
            (&mut p0 as *mut u64).cast(),
            (&mut p1 as *mut u64).cast(),
            (&mut p2 as *mut u64).cast(),
            (&mut p3 as *mut u64).cast(),
            (&mut p4 as *mut u64).cast(),
            (&mut p5 as *mut u64).cast(),
            (&mut p6 as *mut u64).cast(),
        ];

        let rc = unsafe {
            (self.api.cu_launch_kernel)(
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
            return Err(format!("cuLaunchKernel(earley_main) failed: rc={rc}"));
        }
        let sync_rc = unsafe { (self.api.cu_ctx_synchronize)() };
        if sync_rc != 0 {
            return Err(format!("cuCtxSynchronize(earley_main) failed: rc={sync_rc}"));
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
        let d_params = CudaBuf::alloc_upload(&self.api, params_bytes)?;
        let d_lens = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(lens))?;
        let d_units = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(units))?;
        let d_ok = CudaBuf::alloc(&self.api, (count as usize) * 4)?;
        let d_dummy_chart = CudaBuf::alloc(&self.api, 16)?;

        let mut p0 = d_params.dptr;
        let mut p1 = d_lens.dptr;
        let mut p2 = d_units.dptr;
        let mut p3 = d_ok.dptr;
        let mut p4 = d_dummy_chart.dptr;
        let mut kargs: [*mut c_void; 5] = [
            (&mut p0 as *mut u64).cast(),
            (&mut p1 as *mut u64).cast(),
            (&mut p2 as *mut u64).cast(),
            (&mut p3 as *mut u64).cast(),
            (&mut p4 as *mut u64).cast(),
        ];

        let rc = unsafe {
            (self.api.cu_launch_kernel)(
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
            return Err(format!("cuLaunchKernel(cyk_main) failed: rc={rc}"));
        }
        let sync_rc = unsafe { (self.api.cu_ctx_synchronize)() };
        if sync_rc != 0 {
            return Err(format!("cuCtxSynchronize(cyk_main) failed: rc={sync_rc}"));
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
        let d_params = CudaBuf::alloc_upload(&self.api, params_bytes)?;
        let d_meta = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(prob_meta))?;
        let d_clauses = CudaBuf::alloc_upload(&self.api, bytemuck::cast_slice(clause_masks))?;
        let d_out = CudaBuf::alloc(&self.api, (count as usize) * 16)?;

        let mut p0 = d_params.dptr;
        let mut p1 = d_meta.dptr;
        let mut p2 = d_clauses.dptr;
        let mut p3 = d_out.dptr;
        let mut kargs: [*mut c_void; 4] = [
            (&mut p0 as *mut u64).cast(),
            (&mut p1 as *mut u64).cast(),
            (&mut p2 as *mut u64).cast(),
            (&mut p3 as *mut u64).cast(),
        ];

        let rc = unsafe {
            (self.api.cu_launch_kernel)(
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
            return Err(format!("cuLaunchKernel(norm_sat_main) failed: rc={rc}"));
        }
        let sync_rc = unsafe { (self.api.cu_ctx_synchronize)() };
        if sync_rc != 0 {
            return Err(format!("cuCtxSynchronize(norm_sat_main) failed: rc={sync_rc}"));
        }
        d_out.download_u32((count as usize) * 4)
    }
}

impl Drop for CudaEngine {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.cu_ctx_set_current)(self.ctx);
            if !self.module.is_null() {
                let _ = (self.api.cu_module_unload)(self.module);
                self.module = ptr::null_mut();
            }
            let _ = (self.api.cu_device_primary_ctx_release)(self.device);
        }
    }
}
