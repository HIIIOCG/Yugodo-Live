# vendor

Copies of third-party crates with small fixes, used through `[patch.crates-io]`
in `yugodo/Cargo.toml`. Each fix is marked `Yugodo patch` in the source.

## wgpu-core-30.0.2

Unchanged crates.io source of wgpu-core 30.0.2 (MIT / Apache-2.0, licences
kept), except `src/command/pass.rs` `flush_bindings_helper`:

- wgpu re-binds every bind group from the lowest changed one upwards at each
  draw. The window's props set group 1 (material) per draw, and group 2 holds
  the ray-tracing TLAS, so the TLAS was recorded as "used" once per draw
  (about 2,400 times a frame). At `queue.submit` each record walks the TLAS's
  whole BLAS list twice (`validate_acceleration_structure_actions`,
  `set_acceleration_structure_dependencies`): about 12 ms of CPU per frame.
- The patch records a TLAS once per command buffer between acceleration
  structure builds. Builds happen outside passes, so the skipped records were
  exact duplicates; validation is unchanged.

Second fix, `src/command/bind.rs` (`rebind_mask`), used by `pass.rs`
`flush_bindings_helper` and `bundle.rs` `flush_bindings`:

- Setting bind group N made the next draw bind every group from N upwards
  again (their buffer and texture init checks and the HAL call), although
  only N changed. The props set group 1 per draw, so groups 2 (lighting, a
  dozen textures) and 3 were redone for every draw: about 1.5 ms of
  `encoder.finish` per frame in the live room.
- The patch binds only the groups set since the last draw. A pipeline layout
  change still rebinds from the first group whose layout differs, as before
  (`update_expectations`). Each group's binding is independent on DX12 and
  Metal, and on Vulkan a set stays valid while the layout of the sets below
  it is unchanged. `WGPU_REBIND_FOLLOWING=1` gives the old behaviour back.

Drop this folder and the `[patch.crates-io]` lines when moving to a wgpu
release that de-duplicates these records (upstream: gfx-rs/wgpu issue 8510
area, "Optimize this").
