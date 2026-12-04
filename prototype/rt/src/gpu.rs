//! GPU setup: one device per backend, with ray query when the adapter has it.
//!
//! Ray query in wgpu 30 is an *experimental* feature
//! (`Features::EXPERIMENTAL_RAY_QUERY`), exposed by
//!
//! - Vulkan: `VK_KHR_ray_query` + `VK_KHR_acceleration_structure`;
//! - DX12: raytracing tier 1.1 **and** shader model 6.5, which needs the DXC
//!   compiler (`dxcompiler.dll`); with the default FXC compiler wgpu caps the
//!   shader model at 5.1 and does not offer ray query;
//! - Metal: macOS 15 / iOS 18 and an `MTLDevice` that `supportsRaytracing`.
//!
//! Requesting it needs the `ExperimentalFeatures::enabled()` token.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

/// Where a DXC compiler might already be installed (nothing is downloaded).
///
/// Order: `WGPU_DXC_PATH`, `dxcompiler.dll` next to the executable, then the
/// newest Windows SDK's `bin\<version>\x64`.
pub fn find_dxc() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WGPU_DXC_PATH").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    if let Some(next) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("dxcompiler.dll")))
        && next.is_file()
    {
        return Some(next);
    }
    if !cfg!(windows) {
        return None;
    }
    let kits = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    versions.sort();
    versions
        .into_iter()
        .rev()
        .map(|v| v.join("x64/dxcompiler.dll"))
        .find(|p| p.is_file())
}

/// Which backend to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Dx12,
    Vulkan,
    Metal,
}

impl Backend {
    pub fn wgpu(self) -> wgpu::Backends {
        match self {
            Backend::Dx12 => wgpu::Backends::DX12,
            Backend::Vulkan => wgpu::Backends::VULKAN,
            Backend::Metal => wgpu::Backends::METAL,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "dx12" | "d3d12" => Some(Backend::Dx12),
            "vulkan" | "vk" => Some(Backend::Vulkan),
            "metal" | "mtl" => Some(Backend::Metal),
            _ => None,
        }
    }

    /// The backends worth trying on this operating system, best first.
    pub fn for_this_os() -> &'static [Backend] {
        if cfg!(target_os = "macos") || cfg!(target_os = "ios") {
            &[Backend::Metal]
        } else if cfg!(windows) {
            &[Backend::Vulkan, Backend::Dx12]
        } else {
            &[Backend::Vulkan]
        }
    }
}

/// An open device plus what it can do.
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_name: String,
    pub backend: wgpu::Backend,
    pub driver: String,
    /// Ray query was requested and granted.
    pub ray_query: bool,
    /// Timestamp queries on pass boundaries.
    pub timestamps: bool,
    /// Validation errors collected instead of panicking.
    pub errors: Arc<Mutex<Vec<String>>>,
    /// Shader compiler used on DX12 (for the report).
    pub dx12_compiler: Option<String>,
}

impl Gpu {
    /// Open the high-performance adapter of `backend`. Ray query is enabled
    /// when the adapter offers it and `want_ray_query` is set.
    pub fn open(backend: Backend, want_ray_query: bool) -> Result<Gpu> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        descriptor.backends = backend.wgpu();
        let mut dx12_compiler = None;
        if backend == Backend::Dx12 {
            match find_dxc() {
                Some(path) => {
                    dx12_compiler = Some(format!("DXC {}", path.display()));
                    descriptor.backend_options.dx12.shader_compiler =
                        wgpu::Dx12Compiler::DynamicDxc {
                            dxc_path: path.to_string_lossy().into_owned(),
                        };
                }
                None => {
                    dx12_compiler =
                        Some("FXC (no dxcompiler.dll found: no ray query on DX12)".into());
                    descriptor.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
                }
            }
        }
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .map_err(|e| format!("{backend:?}: no adapter: {e}"))?;
        let info = adapter.get_info();
        let available = adapter.features();
        let ray_query =
            want_ray_query && available.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
        let mut features = available & wgpu::Features::TIMESTAMP_QUERY;
        if ray_query {
            features |= wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        }
        let mut limits = wgpu::Limits::default();
        let adapter_limits = adapter.limits();
        limits.max_storage_buffer_binding_size = adapter_limits.max_storage_buffer_binding_size;
        limits.max_buffer_size = adapter_limits.max_buffer_size;
        limits.max_storage_buffers_per_shader_stage =
            adapter_limits.max_storage_buffers_per_shader_stage.min(16);
        limits.max_storage_textures_per_shader_stage =
            adapter_limits.max_storage_textures_per_shader_stage.min(8);
        if ray_query {
            limits = limits.using_minimum_supported_acceleration_structure_values();
            limits.max_blas_primitive_count = adapter_limits.max_blas_primitive_count;
            limits.max_blas_geometry_count = adapter_limits.max_blas_geometry_count;
            limits.max_tlas_instance_count = adapter_limits.max_tlas_instance_count;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("rt"),
            required_features: features,
            required_limits: limits,
            // SAFETY: the experimental ray-query feature is only used through
            // wgpu's validated API; we accept that it may still have bugs.
            experimental_features: if ray_query {
                unsafe { wgpu::ExperimentalFeatures::enabled() }
            } else {
                wgpu::ExperimentalFeatures::disabled()
            },
            ..Default::default()
        }))
        .map_err(|e| format!("{backend:?}: cannot open {}: {e}", info.name))?;
        let errors = Arc::new(Mutex::new(Vec::new()));
        let sink = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            if let Ok(mut list) = sink.lock() {
                list.push(error.to_string());
            }
        }));
        Ok(Gpu {
            device,
            queue,
            adapter_name: info.name.clone(),
            backend: info.backend,
            driver: if info.driver_info.is_empty() {
                info.driver.clone()
            } else {
                format!("{} {}", info.driver, info.driver_info)
            },
            ray_query,
            timestamps: features.contains(wgpu::Features::TIMESTAMP_QUERY),
            errors,
            dx12_compiler,
        })
    }

    /// Validation errors so far (and clears the list).
    pub fn take_errors(&self) -> Vec<String> {
        self.errors
            .lock()
            .map(|mut l| std::mem::take(&mut *l))
            .unwrap_or_default()
    }

    /// Wait for the GPU to finish submitted work.
    pub fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
}
