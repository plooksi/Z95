// Build tweaks that keep `--target x86_64-pc-windows-gnu` producing a
// standalone executable (see `.cargo/config.toml` for the full story):
//
// * The MinGW runtime is linked statically (`-static` and friends,
//   repeated here as final-link arguments so they apply even when a
//   caller's `RUSTFLAGS` overrides `.cargo/config.toml`), so the exe
//   needs no `libgcc_s_seh-1.dll` / `libstdc++-6.dll` /
//   `libwinpthread-1.dll` next to it on a generic Windows machine.
// * Resource compilation (`windres`/`ar`) picks MinGW-prefixed tool
//   names when cross-compiling to the GNU target, instead of the plain
//   host names a same-arch build would use. `Z95_WINDRES` / `Z95_AR`
//   (or `WINDRES` / `AR`) override the choice outright.
//
// Embeds the Z95 icon and version details in the Windows executable.
// Does nothing when building for other platforms.
fn main() {
    println!("cargo:rerun-if-changed=assets/branding/z95.ico");
    println!("cargo:rerun-if-changed=assets/webview2loader/WebView2Loader.dll");
    // The static-link arguments below depend on this file and on the
    // cargo config; neither changes the flags, so no rerun is needed
    // for them beyond Cargo's own fingerprinting of build.rs/config.

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        // `cargo:rustc-link-arg` applies to this package's bins/libs
        // (the final link), not to the build script itself.
        for flag in ["-static", "-static-libgcc", "-static-libstdc++"] {
            println!("cargo:rustc-link-arg={flag}");
        }
        println!("cargo:rustc-link-arg=-Wl,--major-subsystem-version=6");
        println!("cargo:rustc-link-arg=-Wl,--minor-subsystem-version=0");
    }

    if target_os == "windows" {
        let mut res = winres::WindowsResource::new();
        if target_env == "gnu" {
            if let Some(windres) = gnu_tool("windres") {
                res.set_windres_path(&windres);
            }
            if let Some(ar) = gnu_tool("ar") {
                res.set_ar_path(&ar);
            }
        }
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
        if target_env == "gnu" {
            // `winres` hands GNU ld the resource as a static archive
            // (`-lresource`), but that archive member defines no
            // symbols — it is pure `.rsrc` data — so ld's archive
            // search discards it and the exe silently ships with no
            // icon/version resources at all. Force the member in by
            // naming the archive inside a `--whole-archive` group
            // (single `-Wl,...` arg, so the grouping survives the
            // flag's position at the end of the link line); the later
            // `-lresource` search then finds its (symbol-less) member
            // already included and does not pull it twice. The MSVC
            // linker includes resources from libraries unconditionally,
            // so it needs no such treatment.
            let out_dir = std::env::var("OUT_DIR").unwrap_or_default();
            if !out_dir.is_empty() {
                let archive = format!("{}/libresource.a", out_dir.replace('\\', "/"));
                println!("cargo:rustc-link-arg=-Wl,--whole-archive,{archive}");
                println!("cargo:rustc-link-arg=-Wl,--no-whole-archive");
            }
        }
    }
}

/// Name of a MinGW binutils tool (`windres`, `ar`) for this build.
///
/// Returns `None` to keep `winres`'s host default (plain `windres` /
/// `windres.exe` from `PATH`, which is right for a same-host GNU build
/// where the MinGW toolchain providing the linker is on `PATH`). When
/// cross-compiling -- target differs from host -- the tool must be the
/// target-prefixed one (`x86_64-w64-mingw32-windres`), because a
/// same-named host `windres` would emit resources for the wrong arch.
fn gnu_tool(base: &str) -> Option<String> {
    let upper = base.to_ascii_uppercase();
    for var in [format!("Z95_{upper}"), upper] {
        println!("cargo:rerun-if-env-changed={var}");
        if let Ok(v) = std::env::var(&var)
            && !v.is_empty()
        {
            return Some(v);
        }
    }

    let target = std::env::var("TARGET").unwrap_or_default();
    let host = std::env::var("HOST").unwrap_or_default();
    if target.is_empty() || target == host {
        return None;
    }

    // `x86_64-pc-windows-gnu` -> `x86_64-w64-mingw32`, the prefix
    // MinGW-w64 cross toolchains use.
    let triple = target.strip_suffix("-pc-windows-gnu")?;
    let suffix = if host.contains("windows") { ".exe" } else { "" };
    Some(format!("{triple}-w64-mingw32-{base}{suffix}"))
}
