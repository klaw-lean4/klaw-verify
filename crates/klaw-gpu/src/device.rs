//! 멀티-백엔드(`CUDA` · `ROCm/HIP` · `wgpu/Vulkan`) GPU 디바이스 초기화, 컴퓨트 파이프라인 캐싱,
//! VRAM 예산 관리 및 명시적 회수.
//!
//! 백엔드 선택 규칙 (`KLAW_GPU_BACKEND` / `KLAW_GPU`):
//! - `KLAW_GPU_FORCE_CPU=1` 또는 `off`: GPU 비활성화(결정적 CPU 폴백).
//! - `cuda`: NVIDIA CUDA Driver API (`libcuda.so.1` / `nvcuda.dll`) 네이티브 백엔드.
//! - `rocm` (`hip`): AMD ROCm HIP + HIPRTC (`libamdhip64` / `amdhip64`) 네이티브 백엔드.
//! - `wgpu` (`vulkan` / `metal` / `dx12`): 범용 `wgpu` 컴퓨트 백엔드.
//! - `auto` (기본값): `Cuda -> Rocm -> Wgpu` 순서로 탐지해 가장 직접적인 네이티브 백엔드를 선택.

use crate::cuda::CudaEngine;
use crate::rocm::RocmEngine;
use std::sync::{Arc, Mutex, OnceLock};

/// 로컬 6GB급 GPU에서도 피크 VRAM <= 1.5 GiB 이내를 보장하기 위한 단일 디스패치 차트 버퍼 상한(128 MiB).
pub const DEFAULT_DISPATCH_VRAM_CAP_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuBackendKind {
    Cuda,
    Rocm,
    Wgpu,
}

impl GpuBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Rocm => "rocm",
            Self::Wgpu => "wgpu",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackendPolicy {
    Disabled,
    Auto,
    Only(GpuBackendKind),
}

fn current_backend_policy() -> BackendPolicy {
    if std::env::var("KLAW_GPU_FORCE_CPU").ok().as_deref() == Some("1") {
        return BackendPolicy::Disabled;
    }
    if let Ok(g) = std::env::var("KLAW_GPU") {
        let gt = g.trim().to_ascii_lowercase();
        if matches!(gt.as_str(), "off" | "0" | "false" | "cpu") {
            return BackendPolicy::Disabled;
        }
    }
    let raw = std::env::var("KLAW_GPU_BACKEND")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("KLAW_GPU").ok());

    match raw
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("off" | "0" | "false" | "cpu") => BackendPolicy::Disabled,
        Some("cuda" | "nvidia") => BackendPolicy::Only(GpuBackendKind::Cuda),
        Some("rocm" | "hip" | "amd") => BackendPolicy::Only(GpuBackendKind::Rocm),
        Some("wgpu" | "vulkan" | "metal" | "dx12") => BackendPolicy::Only(GpuBackendKind::Wgpu),
        _ => BackendPolicy::Auto,
    }
}

pub struct WgpuEngine {
    pub adapter_info: wgpu::AdapterInfo,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub earley_bgl: wgpu::BindGroupLayout,
    pub earley_pipeline: wgpu::ComputePipeline,
    pub cyk_bgl: wgpu::BindGroupLayout,
    pub cyk_pipeline: wgpu::ComputePipeline,
    pub norm_sat_bgl: wgpu::BindGroupLayout,
    pub norm_sat_pipeline: wgpu::ComputePipeline,
    pub max_dispatch_bytes: usize,
}

impl WgpuEngine {
    pub fn try_new() -> Option<Self> {
        let allow_sw = std::env::var("KLAW_GPU_ALLOW_SOFTWARE").ok().as_deref() == Some("1");
        let mut instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_desc.backends =
            wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(instance_desc);

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .ok()?;

        let info = adapter.get_info();
        if !allow_sw && matches!(info.device_type, wgpu::DeviceType::Cpu) {
            return None;
        }

        let adapter_limits = adapter.limits();
        if adapter_limits.max_compute_workgroup_storage_size < 16_384
            || adapter_limits.max_storage_buffers_per_shader_stage < 6
        {
            return None;
        }

        let mut req_limits = wgpu::Limits::downlevel_defaults();
        req_limits.max_storage_buffers_per_shader_stage =
            adapter_limits.max_storage_buffers_per_shader_stage.min(8);
        req_limits.max_compute_workgroup_storage_size =
            adapter_limits.max_compute_workgroup_storage_size.min(32_768);
        req_limits.max_compute_invocations_per_workgroup =
            adapter_limits.max_compute_invocations_per_workgroup.min(256);
        req_limits.max_compute_workgroup_size_x =
            adapter_limits.max_compute_workgroup_size_x.min(256);
        req_limits.max_storage_buffer_binding_size = adapter_limits
            .max_storage_buffer_binding_size
            .min(256 * 1024 * 1024);
        req_limits.max_buffer_size = adapter_limits.max_buffer_size.min(512 * 1024 * 1024);

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("klaw-gpu-device"),
                required_features: wgpu::Features::empty(),
                required_limits: req_limits.clone(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            },
        ))
        .ok()?;

        let earley_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("klaw-earley-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/earley.wgsl").into()),
        });
        let earley_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("klaw-earley-bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(5, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(6, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let earley_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("klaw-earley-pl"),
            bind_group_layouts: &[Some(&earley_bgl)],
            immediate_size: 0,
        });
        let earley_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("klaw-earley-pipeline"),
            layout: Some(&earley_pl),
            module: &earley_shader,
            entry_point: Some("earley_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let cyk_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("klaw-cyk-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/cyk.wgsl").into()),
        });
        let cyk_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("klaw-cyk-bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let cyk_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("klaw-cyk-pl"),
            bind_group_layouts: &[Some(&cyk_bgl)],
            immediate_size: 0,
        });
        let cyk_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("klaw-cyk-pipeline"),
            layout: Some(&cyk_pl),
            module: &cyk_shader,
            entry_point: Some("cyk_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let norm_sat_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("klaw-norm-sat-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/norm_sat.wgsl").into()),
        });
        let norm_sat_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("klaw-norm-sat-bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let norm_sat_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("klaw-norm-sat-pl"),
            bind_group_layouts: &[Some(&norm_sat_bgl)],
            immediate_size: 0,
        });
        let norm_sat_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("klaw-norm-sat-pipeline"),
            layout: Some(&norm_sat_pl),
            module: &norm_sat_shader,
            entry_point: Some("norm_sat_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let max_dispatch_bytes = (req_limits.max_storage_buffer_binding_size as usize)
            .min(DEFAULT_DISPATCH_VRAM_CAP_BYTES);

        Some(Self {
            adapter_info: info,
            device,
            queue,
            earley_bgl,
            earley_pipeline,
            cyk_bgl,
            cyk_pipeline,
            norm_sat_bgl,
            norm_sat_pipeline,
            max_dispatch_bytes,
        })
    }
}

pub(crate) enum GpuEngine {
    Cuda(CudaEngine),
    Rocm(RocmEngine),
    Wgpu(WgpuEngine),
}

pub struct GpuContext {
    pub backend: GpuBackendKind,
    pub adapter_info: wgpu::AdapterInfo,
    pub max_dispatch_bytes: usize,
    pub(crate) engine: GpuEngine,
}

impl GpuContext {
    pub fn backend_kind(&self) -> GpuBackendKind {
        self.backend
    }

    pub fn device_name(&self) -> &str {
        &self.adapter_info.name
    }

    pub fn try_new_for(kind: GpuBackendKind) -> Option<Arc<Self>> {
        match kind {
            GpuBackendKind::Cuda => {
                let cuda = CudaEngine::try_new()?;
                let max_dispatch_bytes = cuda.max_dispatch_bytes;
                let mut adapter_info = wgpu::AdapterInfo::new(
                    wgpu::DeviceType::DiscreteGpu,
                    wgpu::Backend::Noop,
                );
                adapter_info.name = format!("{} [CUDA]", cuda.device_name);
                adapter_info.vendor = 0x10de;
                adapter_info.driver = "NVIDIA CUDA Driver API".into();
                adapter_info.driver_info = cuda.arch_label.clone();
                Some(Arc::new(Self {
                    backend: GpuBackendKind::Cuda,
                    adapter_info,
                    max_dispatch_bytes,
                    engine: GpuEngine::Cuda(cuda),
                }))
            }
            GpuBackendKind::Rocm => {
                let rocm = RocmEngine::try_new()?;
                let max_dispatch_bytes = rocm.max_dispatch_bytes;
                let mut adapter_info = wgpu::AdapterInfo::new(
                    wgpu::DeviceType::DiscreteGpu,
                    wgpu::Backend::Noop,
                );
                adapter_info.name = format!("{} [ROCm/HIP]", rocm.device_name);
                adapter_info.vendor = 0x1002;
                adapter_info.driver = "AMD ROCm HIP + HIPRTC".into();
                adapter_info.driver_info =
                    format!("VRAM {} MiB", rocm.total_mem_bytes / (1024 * 1024));
                Some(Arc::new(Self {
                    backend: GpuBackendKind::Rocm,
                    adapter_info,
                    max_dispatch_bytes,
                    engine: GpuEngine::Rocm(rocm),
                }))
            }
            GpuBackendKind::Wgpu => {
                let w = WgpuEngine::try_new()?;
                let adapter_info = w.adapter_info.clone();
                let max_dispatch_bytes = w.max_dispatch_bytes;
                Some(Arc::new(Self {
                    backend: GpuBackendKind::Wgpu,
                    adapter_info,
                    max_dispatch_bytes,
                    engine: GpuEngine::Wgpu(w),
                }))
            }
        }
    }

    /// 현재 환경변수 정책(`KLAW_GPU_BACKEND` / `KLAW_GPU` / `KLAW_GPU_FORCE_CPU`)에 따라
    /// 사용 가능한 GPU 백엔드를 초기화한다 (`auto` 우선순위: `Cuda -> Rocm -> Wgpu`).
    pub fn try_new() -> Option<Arc<Self>> {
        match current_backend_policy() {
            BackendPolicy::Disabled => None,
            BackendPolicy::Only(kind) => Self::try_new_for(kind),
            BackendPolicy::Auto => Self::try_new_for(GpuBackendKind::Cuda)
                .or_else(|| Self::try_new_for(GpuBackendKind::Rocm))
                .or_else(|| Self::try_new_for(GpuBackendKind::Wgpu)),
        }
    }
}

fn bgl_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

static GLOBAL_CTX: OnceLock<Mutex<Option<(BackendPolicy, Arc<GpuContext>)>>> = OnceLock::new();

/// 프로세스 내 공유 GPU 컨텍스트를 가져오거나 초기화한다.
/// 런타임 정책(`KLAW_GPU_BACKEND` / `KLAW_GPU_FORCE_CPU`)이 바뀐 경우 기존 컨텍스트를 해제하고 재초기화한다.
pub fn global_gpu_context() -> Option<Arc<GpuContext>> {
    let policy = current_backend_policy();
    if policy == BackendPolicy::Disabled {
        let _ = release_global_gpu_context();
        return None;
    }
    let slot = GLOBAL_CTX.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().ok()?;
    if let Some((prev_pol, ctx)) = guard.as_ref() {
        if *prev_pol == policy {
            return Some(Arc::clone(ctx));
        }
        *guard = None;
    }
    let fresh = GpuContext::try_new()?;
    *guard = Some((policy, Arc::clone(&fresh)));
    Some(fresh)
}

/// `[5 sem]` / `[7 check]` 종료 후 `lake_*` 진입 전에 GPU 디바이스(CUDA 프라이머리 컨텍스트 / ROCm 모듈 / wgpu 파이프라인)
/// 및 호스트 스테이징 메모리를 명시적으로 해제한다 (`#456` Track `GPU-F` 연동).
pub fn release_global_gpu_context() -> bool {
    let Some(slot) = GLOBAL_CTX.get() else {
        return false;
    };
    let Ok(mut guard) = slot.lock() else {
        return false;
    };
    guard.take().is_some()
}
