// Embeds the Z95 icon and version details in the Windows executable
// (MSVC target: `winres` drives rc.exe; `Z95_RC_DIR` overrides the
// toolkit directory when rc.exe is not on PATH). Does nothing when
// building for other platforms.
fn main() {
    println!("cargo:rerun-if-changed=assets/branding/z95.ico");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" {
        let mut res = winres::WindowsResource::new();
        if target_env == "msvc" {
            println!("cargo:rerun-if-env-changed=Z95_RC_DIR");
            if let Ok(rc_dir) = std::env::var("Z95_RC_DIR") {
                res.set_toolkit_path(&rc_dir);
            }
        }

        res.set_icon("assets/branding/z95.ico");
        res.set("ProductName", "Z95");
        res.set("FileDescription", "Z95 update checker");
        res.set("OriginalFilename", "Z95.exe");
        if let Err(e) = res.compile() {
            panic!("failed to embed the Z95 icon: {e}");
        }
    }
}
