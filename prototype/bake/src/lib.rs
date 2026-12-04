//! Baked lighting for static scenes.
//!
//! - [`layout`]: lightmap UVs, from the file's TEXCOORD_1 when it is usable,
//!   otherwise an automatic unwrap, packed into one atlas;
//! - [`bake()`]: direct light (sun, point and spot lights, soft shadows),
//!   sky, emissive surfaces and several bounces, on the GPU with ray query
//!   ([`gpu`]) or on the CPU ([`cpu`]); filtered and dilated ([`denoise`]);
//! - [`probes`]: an SH light-probe grid that characters sample;
//! - [`cache`] and [`job`]: results stored per scene file and light
//!   settings, baked in the background with progress;
//! - [`apply`]: the scene with lightmap coordinates in TEXCOORD_1, for
//!   renderers that already read that set (pbr, yugodo);
//! - [`preview`] and [`view`]: the lightmap as a PNG, and a small renderer
//!   that applies the bake (verification, cost measurement).

pub mod ao_field;
pub mod apply;
pub mod bake;
pub mod bvh;
pub mod cache;
pub mod cpu;
pub mod denoise;
pub mod gpu;
pub mod job;
pub mod layout;
pub mod lights;
pub mod preview;
pub mod probes;
pub mod raster;
pub mod settings;
pub mod sky;
pub mod surface;
pub mod view;

pub use bake::{BakeStats, Baked, GpuContext, Lightmap, ProbeRegion, Progress, bake, bake_regions};
pub use job::{BakeJob, BakedVolume, Device, VolumeJob, load_or_bake, open_ray_query_device};
pub use layout::{LightmapLayout, UnitLayout};
pub use probes::{ProbeGrid, ProbeSample};
pub use settings::{Backend, BakeSettings, SunLight};
