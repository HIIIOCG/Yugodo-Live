//! yugodo: a VRM 0.x / 1.0 model viewer, with a window or without one.
//!
//! * [`glb`], [`gltf`]: the GLB container and the glTF JSON subset, parsed in-house.
//! * [`vrm`]: VRM extensions (version, metadata, humanoid, counts, MToon parameters).
//! * [`model`]: hierarchy, skinning matrices, vertex streams and draw items.
//! * [`animate`]: the workflow host, the rig and expressions of a character.
//! * [`camera`]: automatic framing (`body` / `face`) with orbit, zoom and pan.
//! * [`light`]: the direction of the light, set by two angles.
//! * [`render`]: wgpu renderer (offscreen images and window frames) and PNG encoding.
//! * [`orbit`]: mouse and keyboard movement of the view, independent of any window.
//! * [`window`]: the real-time window (winit).
//! * [`control`]: messages between the HTTP thread and the window loop.
//! * [`server`]: the loopback-only HTTP interface.
//! * [`settings`]: everything the panel changes, undo history, workspaces.
//! * [`perf`]: numbers for the performance overlay (process memory).
//! * [`nodes`]: every card as a node with typed parameters (for the AI and undo).
//! * [`icons`]: Lucide interface icons from the prebuilt atlas.
//! * [`i18n`]: interface text, one table per language.
//! * [`ui`]: the window's user interface (egui): title bar, menus, cards.
//! * [`reload`]: rebuild from source and swap the window for the new build.
//! * [`agents`]: which AIs are changing the window, and which conversation each is.

pub mod agents;
pub mod animate;
pub mod auto_ui;
pub mod bubble_preview;
mod bubble_chat;
/// Which build this is (version, channel, commit) and each channel's ports.
pub mod build_info;
pub mod chat_target;
pub mod camera;
pub mod catalog;
/// Clipping, measured: a character's skinned vertices against prop parts.
pub mod clip_check;
pub mod control;
/// Render debug views: clay, light channels, IDs (see that file).
pub mod debug_view;
pub mod feature;
pub mod foot_ik;
/// Baked global illumination of the feature props (an irradiance volume).
pub mod gi_bake;
pub mod ground;
pub mod glb;
pub mod gltf;
pub mod i18n;
pub mod icons;
pub mod install_scope;
pub mod light;
pub mod measure;
pub mod merge;
pub mod model;
pub mod modeling;
/// The motion check: every state of a character's motion, verified
/// against the scene off screen; and the pose search that fixes it.
pub mod motion_check;
pub mod nodes;
pub mod normal_audit;
pub mod normal_ref;
pub mod orbit;
pub mod output;
/// The chat panel's direct line: tickets, allowed origins, live picture.
pub mod panel_direct;
pub(crate) mod panel_lifetime;
pub mod reload;
pub mod render;
pub mod roam;
pub mod rough_check;
pub mod perf;
pub mod phone_pair;
pub mod pet;
pub mod prefab;
pub mod prop_model;
pub mod server;
pub mod scenery;
pub mod screen;
pub mod settings;
pub mod texel_audit;
pub mod texgen;
pub mod texture_stream;
pub mod tray;
pub mod shapes;
#[cfg(windows)]
pub mod spout;
mod capture_preview;
mod face_take;
pub mod tracking;
pub mod tracking_capture;
pub mod tracking_ui;
pub mod tree;
pub mod tutorial;
pub mod ui;
pub mod vertex_ao;
pub mod vrm;
pub mod window;

/// Errors are plain text: every failure here is something to show to a person
/// (a malformed file, a missing GPU, a bad request), not something to match on.
pub type Res<T> = Result<T, String>;
