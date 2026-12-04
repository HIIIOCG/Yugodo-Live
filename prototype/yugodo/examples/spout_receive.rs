//! A minimal Spout2 receiver, to check the window's picture output from a
//! separate process the way OBS's Spout2 plugin reads it: the sender list,
//! the sender's entry, then the shared Direct3D 11 texture, saved as a PNG.
//!
//!     cargo run --release --example spout_receive -- [sender name] [out.png]
//!
//! With no name it lists the senders and takes the active one.

#[cfg(windows)]
fn main() {
    if let Err(e) = receive() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Spout is Windows only");
}

#[cfg(windows)]
fn open_map(name: &str) -> Result<&'static [u8], String> {
    use windows::Win32::System::Memory::{FILE_MAP_READ, MapViewOfFile, OpenFileMappingA};
    use windows::core::PCSTR;
    let cname = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
    unsafe {
        let map = OpenFileMappingA(FILE_MAP_READ.0, false, PCSTR(cname.as_ptr() as *const u8))
            .map_err(|e| format!("no shared memory {name:?}: {e}"))?;
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            return Err(format!("cannot map {name:?}"));
        }
        // Only the first bytes are read; 256 is the smallest map used here.
        let size = if name == "SpoutSenderNames" { 64 * 256 } else if name == "ActiveSenderName" { 256 } else { 280 };
        Ok(std::slice::from_raw_parts(view.Value as *const u8, size))
    }
}

#[cfg(windows)]
fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

#[cfg(windows)]
fn receive() -> Result<(), String> {
    use windows::Win32::Foundation::{HANDLE, HMODULE};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let names: Vec<String> = open_map("SpoutSenderNames")?.chunks_exact(256).take_while(|s| s[0] != 0).map(cstr).collect();
    println!("senders: {names:?}");
    let active = open_map("ActiveSenderName").map(cstr).unwrap_or_default();
    println!("active sender: {active:?}");
    let name = args.first().cloned().unwrap_or(active);
    let info = open_map(&name)?;
    let word = |i: usize| u32::from_le_bytes([info[i * 4], info[i * 4 + 1], info[i * 4 + 2], info[i * 4 + 3]]);
    let (handle, width, height, format) = (word(0), word(1), word(2), word(3));
    println!("{name:?}: handle 0x{handle:x}, {width}x{height}, DXGI format {format}, from {:?}", cstr(&info[20..276]));

    let (mut device, mut context) = (None, None);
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
    .map_err(|e| format!("no D3D11 device: {e}"))?;
    let (device, context): (ID3D11Device, ID3D11DeviceContext) = (device.unwrap(), context.unwrap());
    let mut shared: Option<ID3D11Texture2D> = None;
    unsafe { device.OpenSharedResource(HANDLE(handle as usize as *mut _), &mut shared) }
        .map_err(|e| format!("cannot open the shared texture: {e}"))?;
    let shared = shared.ok_or("no shared texture")?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { shared.GetDesc(&mut desc) };
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..desc
    };
    let mut staging = None;
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }.map_err(|e| e.to_string())?;
    let staging = staging.unwrap();
    // Count how often the picture changes over a second (is it live?).
    let mut previous: Option<Vec<u8>> = None;
    let mut changes = 0;
    let started = std::time::Instant::now();
    let mut rgba = Vec::new();
    while started.elapsed() < std::time::Duration::from_secs(1) {
        unsafe {
            context.CopyResource(&staging, &shared);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(|e| e.to_string())?;
            rgba.clear();
            for y in 0..desc.Height as usize {
                let row = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), desc.Width as usize * 4);
                for p in row.chunks_exact(4) {
                    rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
            }
            context.Unmap(&staging, 0);
        }
        if previous.as_ref().is_some_and(|p| *p != rgba) {
            changes += 1;
        }
        previous = Some(rgba.clone());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    let transparent = rgba.chunks_exact(4).filter(|p| p[3] == 0).count();
    let opaque = rgba.chunks_exact(4).filter(|p| p[3] == 255).count();
    println!(
        "texture {}x{}: picture changed {changes} times in 1 s; alpha 0: {:.1}%, alpha 255: {:.1}%",
        desc.Width,
        desc.Height,
        100.0 * transparent as f64 / (rgba.len() / 4) as f64,
        100.0 * opaque as f64 / (rgba.len() / 4) as f64
    );
    let out = args.get(1).cloned().unwrap_or_else(|| "spout_receive.png".to_string());
    image::save_buffer(&out, &rgba, desc.Width, desc.Height, image::ColorType::Rgba8).map_err(|e| e.to_string())?;
    println!("saved {out}");
    Ok(())
}
