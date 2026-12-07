// Embeds the Z95 icon and version details in the Windows executable.
// Does nothing when building for other platforms.
fn main() {
    println!("cargo:rerun-if-changed=assets/branding/z95.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/branding/z95.ico");
        res.set("ProductName", "Z95");
        res.set("FileDescription", "Z95 update checker");
        res.set("OriginalFilename", "z95.exe");
        if let Err(e) = res.compile() {
            panic!("failed to embed the Z95 icon: {e}");
        }
    }
}
