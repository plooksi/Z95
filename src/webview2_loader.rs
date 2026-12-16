//! Runtime-loaded WebView2 loader for `x86_64-pc-windows-gnu` builds.
//!
//! `wry` reaches WebView2 through `webview2-com-sys`, whose loader
//! functions are linked as `WebView2LoaderStatic` (statically into the
//! exe) only for MSVC targets. For GNU targets it instead emits
//! `#[link(name = "WebView2Loader.dll")]`, i.e. a hard PE import of
//! `WebView2Loader.dll`. The static library it ships cannot be reused
//! here -- it is MSVC COFF object code depending on the MSVC CRT, CFG
//! dispatch and thread-safe-static initialisation that MinGW/GNU ld do
//! not provide -- so a GNU exe carried a non-system DLL import and the
//! Windows loader refused to start the process at all
//! (`STATUS_DLL_NOT_FOUND`) when that DLL was not sitting next to the
//! exe, even on machines where the verification browser (the only user
//! of WebView2) is unavailable anyway.
//!
//! This module replaces that import with definitions of the same five
//! exported loader functions, compiled only for the GNU x86-64 target
//! (MSVC builds keep the upstream static link, other targets never see
//! this code). Because the definitions live in the final binary, the
//! linker resolves `wry`'s references from them and no longer needs the
//! `WebView2Loader.dll` import library, so the exe has no loader-DLL
//! dependency. On first use the real loader is loaded with
//! `LoadLibraryEx` -- from beside the exe if a distribution shipped it
//! there, otherwise from the official x64 loader embedded below
//! (`assets/webview2loader/WebView2Loader.dll`, version 1.0.3800.47
//! from the `webview2-com-sys` 0.39.1 / Microsoft.Web.WebView2 SDK
//! packages, redistributed with this app), extracted to a
//! per-process temp folder -- and each call is forwarded to it. The
//! loader itself then locates the installed WebView2 Runtime exactly as
//! it does in an MSVC build, so behaviour is unchanged apart from when
//! the DLL is mapped. If neither copy can be loaded the functions
//! return `HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND)`, which `wry`
//! surfaces as an ordinary "could not open the verification browser"
//! error and the app carries on without the fallback -- instead of the
//! process never starting.

#![allow(dead_code)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

/// The official x64 `WebView2Loader.dll`, embedded so a GNU build needs
/// no second file beside the exe. Included only in the module compiled
/// for the GNU x86-64 target (see the `cfg` on this module in
/// `main.rs`); keep it in step with the `webview2-com-sys` version in
/// `Cargo.lock` when `wry` is updated.
static EMBEDDED_LOADER: &[u8] = include_bytes!("../assets/webview2loader/WebView2Loader.dll");

/// `HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND)`: the loader DLL (or the
/// requested export) could not be found.
const E_MOD_NOT_FOUND: i32 = 0x8007_007E_u32 as i32;

/// `LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`:
/// the application directory and the system directory only -- notably
/// *not* the current directory or `PATH`, which a plain `LoadLibrary`
/// would also search.
const LOAD_LIBRARY_FLAGS: u32 = 0x0000_0200 | 0x0000_0800;

type CreateEnvironmentFn = unsafe extern "system" fn(*mut c_void) -> i32;
type CreateEnvironmentWithOptionsFn =
    unsafe extern "system" fn(*const u16, *const u16, *mut c_void, *mut c_void) -> i32;
type GetVersionFn = unsafe extern "system" fn(*const u16, *mut *mut u16) -> i32;
type GetVersionWithOptionsFn =
    unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut u16) -> i32;
type CompareVersionsFn = unsafe extern "system" fn(*const u16, *const u16, *mut i32) -> i32;

/// The loader entry points resolved from the loaded DLL, if present.
struct Loader {
    create_environment: Option<CreateEnvironmentFn>,
    create_environment_with_options: Option<CreateEnvironmentWithOptionsFn>,
    get_version: Option<GetVersionFn>,
    get_version_with_options: Option<GetVersionWithOptionsFn>,
    compare_versions: Option<CompareVersionsFn>,
}

static LOADER: OnceLock<Option<Loader>> = OnceLock::new();

unsafe extern "system" {
    fn LoadLibraryExW(file_name: *const u16, reserved: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Loads `WebView2Loader.dll` beside the exe if present, else extracts
/// the embedded copy to a per-process temp folder and loads that. The
/// module handle (and the module itself) intentionally lives for the
/// rest of the process. Returns `None` when neither copy loads.
fn load_loader_module() -> Option<*mut c_void> {
    // SAFETY: every pointer passed here is either null or points to
    // NUL-terminated UTF-16 / ASCII data that outlives the call.
    unsafe {
        let plain_name = wide("WebView2Loader.dll");
        let module = LoadLibraryExW(
            plain_name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_FLAGS,
        );
        if !module.is_null() {
            return Some(module);
        }

        let extracted = extract_embedded_loader()?;
        let path = wide(&extracted.to_string_lossy());
        let module = LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), 0);
        if module.is_null() { None } else { Some(module) }
    }
}

/// Writes the embedded loader next to a per-process temp directory name
/// and returns its path. The pid in the folder name keeps concurrent
/// Z95 processes (and a stale copy left by a crashed one) from racing
/// over the same file while it is being written or loaded.
fn extract_embedded_loader() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("z95-webview2loader-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("WebView2Loader.dll");
    std::fs::write(&path, EMBEDDED_LOADER).ok()?;
    Some(path)
}

fn load_loader() -> Option<Loader> {
    let module = load_loader_module()?;

    /// Resolves one export of `module` as `T` (a loader function-pointer
    /// type), or `None` when the export is absent.
    ///
    /// # Safety
    /// `module` must be a handle from a successful `LoadLibraryExW`
    /// that stays loaded for the rest of the process (it is never
    /// freed here), and `T` must be the function's real signature --
    /// the documented loader signatures, the same ones
    /// `webview2-com-sys` declares.
    unsafe fn resolve<T>(module: *mut c_void, name: &str) -> Option<T> {
        let c_name = std::ffi::CString::new(name).ok()?;
        let p = unsafe { GetProcAddress(module, c_name.as_ptr().cast::<u8>()) };
        if p.is_null() {
            None
        } else {
            // Function pointers and data pointers have the same size
            // and representation on this target.
            Some(unsafe { std::mem::transmute_copy(&p) })
        }
    }

    // SAFETY: `module` comes from `load_loader_module`, which never
    // frees it, so the resolved pointers stay valid for the process
    // lifetime; see `resolve`.
    Some(Loader {
        create_environment: unsafe { resolve(module, "CreateCoreWebView2Environment") },
        create_environment_with_options: unsafe {
            resolve(module, "CreateCoreWebView2EnvironmentWithOptions")
        },
        get_version: unsafe { resolve(module, "GetAvailableCoreWebView2BrowserVersionString") },
        get_version_with_options: unsafe {
            resolve(
                module,
                "GetAvailableCoreWebView2BrowserVersionStringWithOptions",
            )
        },
        compare_versions: unsafe { resolve(module, "CompareBrowserVersions") },
    })
}

fn loader() -> Option<&'static Loader> {
    LOADER.get_or_init(load_loader).as_ref()
}

/// References every shim entry point so the linker cannot discard them
/// as dead code before `wry`'s references are resolved.
pub fn ensure_linked() {
    let _ = std::hint::black_box(CreateCoreWebView2Environment as *const () as usize);
    let _ = std::hint::black_box(CreateCoreWebView2EnvironmentWithOptions as *const () as usize);
    let _ =
        std::hint::black_box(GetAvailableCoreWebView2BrowserVersionString as *const () as usize);
    let _ = std::hint::black_box(
        GetAvailableCoreWebView2BrowserVersionStringWithOptions as *const () as usize,
    );
    let _ = std::hint::black_box(CompareBrowserVersions as *const () as usize);
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateCoreWebView2Environment(
    environment_created_handler: *mut c_void,
) -> i32 {
    match loader().and_then(|l| l.create_environment) {
        Some(f) => unsafe { f(environment_created_handler) },
        None => E_MOD_NOT_FOUND,
    }
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateCoreWebView2EnvironmentWithOptions(
    browser_executable_folder: *const u16,
    user_data_folder: *const u16,
    environment_options: *mut c_void,
    environment_created_handler: *mut c_void,
) -> i32 {
    match loader().and_then(|l| l.create_environment_with_options) {
        Some(f) => unsafe {
            f(
                browser_executable_folder,
                user_data_folder,
                environment_options,
                environment_created_handler,
            )
        },
        None => E_MOD_NOT_FOUND,
    }
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetAvailableCoreWebView2BrowserVersionString(
    browser_executable_folder: *const u16,
    version_info: *mut *mut u16,
) -> i32 {
    match loader().and_then(|l| l.get_version) {
        Some(f) => unsafe { f(browser_executable_folder, version_info) },
        None => E_MOD_NOT_FOUND,
    }
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetAvailableCoreWebView2BrowserVersionStringWithOptions(
    browser_executable_folder: *const u16,
    environment_options: *mut c_void,
    version_info: *mut *mut u16,
) -> i32 {
    match loader().and_then(|l| l.get_version_with_options) {
        Some(f) => unsafe { f(browser_executable_folder, environment_options, version_info) },
        None => E_MOD_NOT_FOUND,
    }
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CompareBrowserVersions(
    version1: *const u16,
    version2: *const u16,
    result: *mut i32,
) -> i32 {
    match loader().and_then(|l| l.compare_versions) {
        Some(f) => unsafe { f(version1, version2, result) },
        None => E_MOD_NOT_FOUND,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The shim must reach the real loader and report the installed
    // runtime's version exactly like the directly imported DLL did.
    // On a machine without the WebView2 Runtime the loader returns an
    // error instead, which is also correct behaviour -- the app treats
    // the feature as unavailable -- so only a machine that has the
    // runtime (per the same registry check the app uses) must succeed.
    #[test]
    fn loader_reports_installed_runtime_version() {
        unsafe extern "system" {
            fn CoTaskMemFree(pv: *mut c_void);
        }
        let mut version: *mut u16 = std::ptr::null_mut();
        let hr =
            unsafe { GetAvailableCoreWebView2BrowserVersionString(std::ptr::null(), &mut version) };
        if hr != 0 {
            assert!(
                !crate::webview::runtime_available(),
                "loader failed with {hr:#010x} although the WebView2 Runtime is installed"
            );
            return;
        }
        assert!(!version.is_null(), "S_OK with a null version string");
        let mut len = 0;
        while unsafe { *version.add(len) } != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(version, len) });
        unsafe { CoTaskMemFree(version.cast::<c_void>()) };
        assert!(text.contains('.'), "runtime version looks odd: {text}");
    }
}
