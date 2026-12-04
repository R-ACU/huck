fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Version resource of huck.exe: Task Manager, the file's properties and
        // the Windows search show "Huck" from here. FileVersion and
        // ProductVersion (strings and numbers) come from CARGO_PKG_VERSION.
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Huck");
        res.set("FileDescription", "Huck");
        res.set("CompanyName", "R-ACU");
        res.set("InternalName", "huck");
        res.set("OriginalFilename", "huck.exe");
        res.set("FileVersion", &version);
        res.set("ProductVersion", &version);
        // only the app itself; the tools (huck-brand, huck-sign) are never shipped
        if let Err(e) = res.compile_for("huck") {
            println!("cargo:warning=icon resource failed: {e}");
        }
    }
}
