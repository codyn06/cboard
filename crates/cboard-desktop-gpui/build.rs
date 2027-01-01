//! Gives the Windows executable its icon (also the window's: GPUI loads resource 1) and details.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/icons/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("packaging/icons/icon.ico")
        .set("ProductName", "cboard")
        .set("FileDescription", "cboard")
        .set("InternalName", "cboard")
        .set("OriginalFilename", "cboard.exe")
        .compile()
        .expect("embed the Windows icon");
}
