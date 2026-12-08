//! Embeds the exe's icon and version text on Windows: Explorer, shortcuts and
//! the taskbar take the icon (resource ID 1, the first icon), and Task Manager
//! shows the file description. The art comes from `assets/make_icon.py`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("assets/icon.ico")
        .set("FileDescription", "emu launcher")
        .set("ProductName", "emu launcher");
    resource
        .compile()
        .expect("could not embed the exe icon and version info (needs the Windows SDK's rc.exe)");
}
