//! Windows: puts the app icon (and version info) into the `.exe`.
//! Other hosts or targets: nothing.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/rust-pane.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon/rust-pane.ico");
        res.compile().expect("Windows resource (app icon)");
    }
}
