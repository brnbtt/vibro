//! Embeds the app icon (drawn in `src/icon.rs`) and version info into the exe, so the downloaded
//! `vibro.exe` already looks like vibro in Explorer and Task Manager.

use std::path::PathBuf;

#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let app = out.join("vibro.ico");
    let paused = out.join("vibro-paused.ico");
    std::fs::write(&app, icon::ico_bytes()).unwrap();
    std::fs::write(&paused, icon::paused_ico_bytes()).unwrap();
    let mut res = winresource::WindowsResource::new();
    res.set_icon(app.to_str().unwrap());
    res.set_icon_with_id(paused.to_str().unwrap(), "2");
    res.set("FileDescription", "vibro");
    res.set("ProductName", "vibro");
    res.set("LegalCopyright", "MIT license");
    if let Err(e) = res.compile() {
        // Not fatal: the app works without it, it just has the generic exe icon.
        println!("cargo:warning=couldn't embed the icon: {e}");
    }
}
