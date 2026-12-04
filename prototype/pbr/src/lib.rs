//! Physically based shading for static scenes in the viewer.
//!
//! - glTF 2.0 metallic-roughness materials: base color, metallic,
//!   roughness, normal, occlusion and emissive textures, either UV set,
//!   `KHR_texture_transform`, vertex colors, alpha modes, unlit;
//! - `KHR_lights_punctual` directional, point and spot lights in their
//!   units (lux, candela); no shadows yet;
//! - ambient light from a procedural sky ([`sky`]) whose sun follows the
//!   main light: SH irradiance for diffuse, a GGX-prefiltered cube for
//!   specular ([`env`]);
//! - output is linear HDR ([`renderer::HDR_FORMAT`]) for `prototype/fx`'s
//!   tone mapping. [`renderer::pre_exposure`] keeps scene and MToon
//!   characters on one brightness scale (see README).
//!
//! Scene input comes from the `scene` crate ([`mesh::PbrScene::from_scene`]).

pub mod env;
pub mod mesh;
pub mod renderer;
pub mod shadow;
pub mod sky;

pub use env::EnvironmentSettings;
pub use mesh::{LightKind, PbrScene, PunctualLight};
pub use renderer::{
    light_bytes, pre_exposure, EnvironmentBindings, FrameSettings, Frustum, GpuScene, PassConfig, PbrRenderer, SceneUploader, Targets, View,
    DEPTH_FORMAT, HDR_FORMAT, LIGHT_SIZE, SHADING_WGSL,
};
pub use shadow::{ShadowMaps, ShadowSettings, ShadowUniform, SHADOW_FORMAT};
pub use sky::SkyParams;
