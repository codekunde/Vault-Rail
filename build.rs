// Puts the icon (and name, version and copyright) into vault-rail.exe as resource 1, so Explorer,
// shortcuts and a taskbar pin show it; the window gets the same resource at start
// (`platform::windows::set_window_icons`). The icon is made by assets/make_icon.py.
// Needs `rc.exe` from the Windows SDK.
fn main() {
    println!("cargo:rerun-if-changed=assets/vault-rail.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/vault-rail.ico")
            .set("ProductName", "Vault Rail")
            .set("FileDescription", "Vault Rail")
            .set("CompanyName", "CodeKunde")
            .set("LegalCopyright", "Copyright (c) 2026 CodeKunde.");
        if let Err(e) = res.compile() {
            panic!("could not embed the icon: {e}");
        }
    }
}
