//! Post-processing for the yugodo renderer.
//!
//! The renderer draws the scene into an HDR colour texture (`Rgba16Float`,
//! linear) and hands it to [`PostFx::encode`] together with its depth. The
//! effects run as full-screen render passes recorded into the caller's command
//! encoder and end in the caller's output target (normally an 8-bit sRGB
//! texture or a window surface):
//!
//! ```text
//! HDR colour ─▶ [character shaders, see `shaders`] ─▶ bloom down chain ─▶ bloom up chain ─┐
//!     └───────────────────────────────────────────▶ composite (exposure, bloom, tone map, sRGB)
//!                                                      └─▶ [FXAA] ─▶ output
//! ```
//!
//! The composite also does the part a camera does ([`grade`]): white balance
//! and exposure metered from the frame (two tiny passes in front of it),
//! highlight protection, shadow lift, then contrast and saturation.
//!
//! Every user-facing knob lives in [`Settings`]; [`settings::PARAMS`] describes
//! each one (label, range, default) for the "畫質" card.
//!
//! [`GpuTimer`] times each pass with timestamp queries and reports "n/a" on
//! devices without them.

pub mod grade;
pub mod pattern;
pub mod post;
pub mod settings;
pub mod timer;
pub mod util;
pub mod shaders;
pub mod toon;
/// The earlier name of [`shaders`] (kept so `fx::styles::Camera` still works).
pub use shaders as styles;
pub mod yugo_style_post;
pub mod pbr_realistic;
mod yugo_luts;

pub use grade::GradeMode;
pub use post::{Inputs, PostFx, HDR_FORMAT};
pub use settings::{Settings, Tonemap, Upscaler};
pub use timer::{GpuTimer, PassTiming};
