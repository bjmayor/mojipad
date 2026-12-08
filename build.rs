// Embed the icon into mojipad.exe on Windows.
fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.compile().expect("embed Windows resources");
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
