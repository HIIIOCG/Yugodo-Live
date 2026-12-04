//! Windows only: embed version info and the app icon so Windows shows "Yugodo" instead of the
//! file name (yugodo.exe) in the firewall prompt, Task Manager and the
//! file's Properties. Needs the Windows SDK's rc.exe; without it the build
//! goes on with a warning (the program works the same, only the name shown
//! by Windows falls back to the file name).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app-icon/yugodo.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The window's thread (main) creates the GPU pipelines. With DX12 and
    // the FXC compiler, compiling the big mesh shaders overflowed the default
    // 1 MB main-thread stack (RTX 2070, 2026-12-03). 16 MB, reserved only.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:16777216");
    }
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set("FileDescription", "Yugodo")
            .set("ProductName", "Yugodo")
            .set("CompanyName", "HIIIO")
            .set("InternalName", "Yugodo")
            // File icon in Explorer, and the default for the taskbar.
            .set_icon("assets/app-icon/yugodo.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=no version info embedded (Windows will show the file name): {e}");
        }
    }
}
