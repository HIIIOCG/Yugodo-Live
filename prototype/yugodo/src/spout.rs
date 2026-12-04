//! A Spout2 sender written against the protocol, without the Spout SDK
//! (Windows only). Streaming software with a Spout receiver (OBS with the
//! Spout2 plugin, Streamlabs, TouchDesigner, Resolume, ...) lists the sender
//! by name and reads its picture, alpha included.
//!
//! What a receiver looks for (leadedge/Spout2, SpoutGL/SpoutSenderNames.cpp,
//! SpoutSharedMemory.cpp and SpoutDirectX.cpp, version 2.007):
//!
//! - `SpoutSenderNames`: shared memory of 64 slots × 256 bytes, one
//!   NUL-terminated sender name per slot, sorted, the list ended by a slot
//!   whose first byte is 0. Guarded by the mutex `SpoutSenderNames_mutex`.
//! - `ActiveSenderName`: 256 bytes, the name of the sender receivers pick
//!   when none is chosen (the newest one). Mutex `ActiveSenderName_mutex`.
//! - `<name>`: 280 bytes of [`SharedTextureInfo`], mutex `<name>_mutex`.
//! - The picture: a D3D11 texture made with `D3D11_RESOURCE_MISC_SHARED`
//!   (a legacy share handle, 32 bits), DXGI_FORMAT_B8G8R8A8_UNORM.
//! - `<name>_SpoutAccessMutex`: held while the texture is written, so a
//!   receiver never copies half a frame.
//!
//! The renderer is Direct3D 12 (wgpu); this sender has its own Direct3D 11
//! device and fills the shared texture from memory (`send`), so nothing of
//! wgpu's device is shared.

use std::ffi::{CString, c_void};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_RESOURCE_MISC_SHARED,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIResource;
use windows::Win32::System::Memory::{
    CreateFileMappingA, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingA, PAGE_READWRITE,
    UnmapViewOfFile,
};
use windows::Win32::System::Threading::{CreateMutexA, ReleaseMutex, WaitForSingleObject};
use windows::core::{Interface, PCSTR};

const NAMES_MAP: &str = "SpoutSenderNames";
const ACTIVE_MAP: &str = "ActiveSenderName";
const MAX_SENDERS: usize = 64;
const NAME_LEN: usize = 256;
/// How long the SDK waits for any of its mutexes (ms).
const LOCK_MS: u32 = 67;
/// DXGI_FORMAT_B8G8R8A8_UNORM, what every Spout receiver reads.
const FORMAT_BGRA: u32 = 87;

/// The sender's entry, as the SDK lays it out (280 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct SharedTextureInfo {
    share_handle: u32,
    width: u32,
    height: u32,
    format: u32,
    usage: u32,
    /// The sender program's path, as bytes.
    description: [u8; 256],
    partner_id: u32,
}

const _: () = assert!(std::mem::size_of::<SharedTextureInfo>() == 280);

/// A named file mapping and the mutex the SDK pairs with it (`<name>_mutex`).
struct SharedMemory {
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    mutex: HANDLE,
    size: usize,
}

impl SharedMemory {
    /// Open the mapping if it exists (keeping its size), else create it.
    fn open_or_create(name: &str, size: usize) -> Result<SharedMemory, String> {
        let cname = CString::new(name).map_err(|_| "bad shared memory name".to_string())?;
        let mutex_name = CString::new(format!("{name}_mutex")).map_err(|_| "bad mutex name".to_string())?;
        unsafe {
            let map = match OpenFileMappingA(FILE_MAP_ALL_ACCESS.0, false, PCSTR(cname.as_ptr() as *const u8)) {
                Ok(map) => map,
                Err(_) => CreateFileMappingA(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, size as u32, PCSTR(cname.as_ptr() as *const u8))
                    .map_err(|e| format!("cannot create shared memory {name}: {e}"))?,
            };
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(map);
                return Err(format!("cannot map shared memory {name}"));
            }
            let mutex = CreateMutexA(None, false, PCSTR(mutex_name.as_ptr() as *const u8))
                .map_err(|e| format!("cannot create mutex {name}_mutex: {e}"))?;
            Ok(SharedMemory { map, view, mutex, size })
        }
    }

    /// Run `f` on the bytes with the mutex held (`None`: not got in time).
    fn with<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        unsafe {
            let wait = WaitForSingleObject(self.mutex, LOCK_MS);
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                return None;
            }
            let bytes = std::slice::from_raw_parts_mut(self.view.Value as *mut u8, self.size);
            let result = f(bytes);
            let _ = ReleaseMutex(self.mutex);
            Some(result)
        }
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.map);
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// The names in the sender list.
fn read_names(bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks_exact(NAME_LEN)
        .take(MAX_SENDERS)
        .take_while(|slot| slot[0] != 0)
        .map(|slot| {
            let end = slot.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
            String::from_utf8_lossy(&slot[..end]).into_owned()
        })
        .collect()
}

/// Write the list back the SDK's way: sorted, unique, ended by an empty slot.
fn write_names(bytes: &mut [u8], names: &[String]) {
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    sorted.dedup();
    let slots = (bytes.len() / NAME_LEN).min(MAX_SENDERS);
    for (i, slot) in bytes.chunks_exact_mut(NAME_LEN).take(slots).enumerate() {
        match sorted.get(i) {
            Some(name) => {
                slot.fill(0);
                let n = name.len().min(NAME_LEN - 1);
                slot[..n].copy_from_slice(&name.as_bytes()[..n]);
            }
            None => {
                slot[0] = 0;
                break;
            }
        }
    }
}

/// One Spout sender: its entry in the sender list and its shared texture.
pub struct SpoutSender {
    name: String,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    texture: Option<(ID3D11Texture2D, u32, u32)>,
    names: SharedMemory,
    info: SharedMemory,
    access: HANDLE,
    /// The program's path, for the entry's description.
    description: [u8; 256],
}

// The D3D11 objects are used from the one thread that owns the sender.
unsafe impl Send for SpoutSender {}

impl SpoutSender {
    /// Register a sender called `name`, or `name 2`, `name 3`, ... when a
    /// running program already sends under it.
    pub fn new(name: &str) -> Result<SpoutSender, String> {
        let names = SharedMemory::open_or_create(NAMES_MAP, MAX_SENDERS * NAME_LEN)?;
        let taken = names.with(|bytes| read_names(bytes)).ok_or("the Spout sender list is busy")?;
        let chosen = (1..=MAX_SENDERS)
            .map(|i| if i == 1 { name.to_string() } else { format!("{name} {i}") })
            .find(|candidate| !taken.contains(candidate) || !sender_alive(candidate))
            .ok_or("too many Spout senders")?;
        let (device, context) = d3d11_device()?;
        let info = SharedMemory::open_or_create(&chosen, std::mem::size_of::<SharedTextureInfo>())?;
        let access_name = CString::new(format!("{chosen}_SpoutAccessMutex")).map_err(|_| "bad sender name".to_string())?;
        let access = unsafe { CreateMutexA(None, false, PCSTR(access_name.as_ptr() as *const u8)) }
            .map_err(|e| format!("cannot create the Spout access mutex: {e}"))?;
        let mut description = [0u8; 256];
        if let Ok(exe) = std::env::current_exe() {
            let path = exe.to_string_lossy();
            let n = path.len().min(255);
            description[..n].copy_from_slice(&path.as_bytes()[..n]);
        }
        names
            .with(|bytes| {
                let mut list = read_names(bytes);
                list.push(chosen.clone());
                write_names(bytes, &list);
            })
            .ok_or("the Spout sender list is busy")?;
        let active = SharedMemory::open_or_create(ACTIVE_MAP, NAME_LEN)?;
        active.with(|bytes| {
            bytes.fill(0);
            let n = chosen.len().min(NAME_LEN - 1);
            bytes[..n].copy_from_slice(&chosen.as_bytes()[..n]);
        });
        Ok(SpoutSender { name: chosen, device, context, texture: None, names, info, access, description })
    }

    /// The name receivers list.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Send one picture: `bgra` is `height` rows of `width` BGRA pixels
    /// (straight alpha), `pitch` bytes apart.
    pub fn send(&mut self, bgra: &[u8], width: u32, height: u32, pitch: u32) -> Result<(), String> {
        if bgra.len() < pitch as usize * height as usize {
            return Err("picture smaller than its size".to_string());
        }
        if self.texture.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (width, height)) {
            self.make_texture(width, height)?;
        }
        let Some((texture, _, _)) = &self.texture else { return Err("no shared texture".to_string()) };
        unsafe {
            // A receiver holds this while it copies; skip the frame rather
            // than wait long.
            let wait = WaitForSingleObject(self.access, LOCK_MS);
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                return Ok(());
            }
            self.context.UpdateSubresource(texture, 0, None, bgra.as_ptr() as *const c_void, pitch, 0);
            self.context.Flush();
            let _ = ReleaseMutex(self.access);
        }
        Ok(())
    }

    fn make_texture(&mut self, width: u32, height: u32) -> Result<(), String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        };
        let mut texture = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(|e| format!("cannot create the Spout texture {width}x{height}: {e}"))?;
        let texture = texture.ok_or("no Spout texture")?;
        let handle = unsafe { texture.cast::<IDXGIResource>().and_then(|r| r.GetSharedHandle()) }
            .map_err(|e| format!("cannot share the Spout texture: {e}"))?;
        unsafe { self.context.Flush() };
        let info = SharedTextureInfo {
            share_handle: handle.0 as usize as u32,
            width,
            height,
            format: FORMAT_BGRA,
            usage: 0,
            description: self.description,
            partner_id: 0,
        };
        self.info
            .with(|bytes| bytes[..280].copy_from_slice(bytemuck_info(&info)))
            .ok_or("the Spout sender entry is busy")?;
        self.texture = Some((texture, width, height));
        Ok(())
    }
}

fn bytemuck_info(info: &SharedTextureInfo) -> &[u8] {
    unsafe { std::slice::from_raw_parts(info as *const SharedTextureInfo as *const u8, 280) }
}

impl Drop for SpoutSender {
    fn drop(&mut self) {
        let name = self.name.clone();
        self.names.with(|bytes| {
            let list: Vec<String> = read_names(bytes).into_iter().filter(|n| *n != name).collect();
            write_names(bytes, &list);
        });
        if let Ok(active) = SharedMemory::open_or_create(ACTIVE_MAP, NAME_LEN) {
            active.with(|bytes| {
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
                if bytes[..end] == *name.as_bytes() {
                    bytes.fill(0);
                }
            });
        }
        // Receivers see the entry gone once every handle to it is closed.
        self.info.with(|bytes| bytes.fill(0));
        unsafe {
            let _ = CloseHandle(self.access);
        }
    }
}

/// Whether a listed sender still has its entry (a program that crashed
/// leaves its name in the list).
fn sender_alive(name: &str) -> bool {
    let Ok(cname) = CString::new(name) else { return false };
    match unsafe { OpenFileMappingA(FILE_MAP_ALL_ACCESS.0, false, PCSTR(cname.as_ptr() as *const u8)) } {
        Ok(map) => {
            unsafe {
                let _ = CloseHandle(map);
            }
            true
        }
        Err(_) => false,
    }
}

fn d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|e| format!("cannot create a Direct3D 11 device for Spout: {e}"))?;
    Ok((device.ok_or("no Direct3D 11 device")?, context.ok_or("no Direct3D 11 context")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sender_list_is_sorted_and_ended_by_an_empty_slot() {
        let mut bytes = vec![0xAAu8; NAME_LEN * 4];
        write_names(&mut bytes, &["b".to_string(), "a".to_string(), "b".to_string()]);
        assert_eq!(read_names(&bytes), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(bytes[2 * NAME_LEN], 0);
    }
}
