//! Does ray query actually work here? Build a one-triangle acceleration
//! structure and shoot two rays at it from a compute shader.

use wgpu::util::DeviceExt;

use crate::gpu::{Backend, Gpu, Result};

const SHADER: &str = r#"
enable wgpu_ray_query;

@group(0) @binding(0) var acc: acceleration_structure;
@group(0) @binding(1) var<storage, read_write> result: array<f32, 2>;

fn shoot(origin: vec3<f32>) -> f32 {
    var rq: ray_query;
    rayQueryInitialize(&rq, acc, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, 0xFFu, 0.0, 100.0, origin, vec3<f32>(0.0, 0.0, 1.0)));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if (hit.kind == RAY_QUERY_INTERSECTION_NONE) {
        return -1.0;
    }
    return hit.t;
}

@compute @workgroup_size(1)
fn main() {
    result[0] = shoot(vec3<f32>(0.0, 0.0, -2.0)); // through the triangle: t = 2
    result[1] = shoot(vec3<f32>(5.0, 0.0, -2.0)); // beside it: miss
}
"#;

/// What one backend can do.
#[derive(Clone, Debug)]
pub struct ProbeResult {
    pub backend: Backend,
    pub adapter: String,
    pub driver: String,
    pub dx12_compiler: Option<String>,
    /// The adapter offers `EXPERIMENTAL_RAY_QUERY`.
    pub ray_query_offered: bool,
    /// The smoke test hit at t = 2 and missed beside the triangle.
    pub smoke_test: std::result::Result<(f32, f32), String>,
}

/// Probe one backend.
pub fn probe(backend: Backend) -> Result<ProbeResult> {
    let gpu = Gpu::open(backend, true)?;
    let mut result = ProbeResult {
        backend,
        adapter: gpu.adapter_name.clone(),
        driver: gpu.driver.clone(),
        dx12_compiler: gpu.dx12_compiler.clone(),
        ray_query_offered: gpu.ray_query,
        smoke_test: Err("ray query not offered".into()),
    };
    if gpu.ray_query {
        result.smoke_test = smoke_test(&gpu);
    }
    Ok(result)
}

fn smoke_test(gpu: &Gpu) -> std::result::Result<(f32, f32), String> {
    let device = &gpu.device;
    let vertices: [f32; 9] = [-1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0];
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("probe vertices"),
        contents: bytemuck::cast_slice(&vertices),
        usage: wgpu::BufferUsages::BLAS_INPUT,
    });
    let size = wgpu::BlasTriangleGeometrySizeDescriptor {
        vertex_format: wgpu::VertexFormat::Float32x3,
        vertex_count: 3,
        index_format: None,
        index_count: None,
        flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
    };
    let blas = device.create_blas(
        &wgpu::CreateBlasDescriptor {
            label: Some("probe blas"),
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        },
        wgpu::BlasGeometrySizeDescriptors::Triangles {
            descriptors: vec![size.clone()],
        },
    );
    let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("probe tlas"),
        max_instances: 1,
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    });
    tlas[0] = Some(wgpu::TlasInstance::new(
        &blas,
        [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        0,
        0xFF,
    ));

    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe output"),
        size: 8,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe readback"),
        size: 8,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("probe"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("probe"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.build_acceleration_structures(
        [&wgpu::BlasBuildEntry {
            blas: &blas,
            geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                size: &size,
                vertex_buffer: &vertex_buffer,
                first_vertex: 0,
                vertex_stride: 12,
                index_buffer: None,
                first_index: None,
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        }],
        [&tlas],
    );
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("probe"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: tlas.as_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 8);
    gpu.queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    gpu.wait();
    let errors = gpu.take_errors();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    let data = readback
        .slice(..)
        .get_mapped_range()
        .map_err(|e| e.to_string())?;
    let bytes: &[u8] = &data;
    let values: &[f32] = bytemuck::cast_slice(bytes);
    let (hit, miss) = (values[0], values[1]);
    if (hit - 2.0).abs() < 1e-3 && miss < 0.0 {
        Ok((hit, miss))
    } else {
        Err(format!("wrong results: hit {hit}, miss {miss}"))
    }
}
