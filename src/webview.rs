//! The verification browser: an embedded WebView2 used to load a thread page
//! a human can get past Cloudflare's challenge, so its rendered HTML can be
//! read when the plain HTTP fetch cannot (see `crate::f95::fetch_thread`).
//!
//! This is a fallback for threads F95Zone's version tracker does not know —
//! tracked threads never need it. It is deliberately inert when the WebView2
//! Runtime is not installed (checked up front via the registry, per
//! Microsoft's distribution guidance): no install prompt, no bundled runtime,
//! the feature is simply unavailable. The profile lives under
//! `settings::webview_profile_dir`, so a Cloudflare clearance earned in it
//! carries over between runs and later verifications usually need no
//! interaction at all.
//!
//! Containment: top-level navigations are restricted to HTTPS on
//! f95zone.to, new windows and downloads are denied, devtools are off, and
//! the only thing read back is the rendered page HTML (size-capped by the
//! caller, then parsed and sanitised exactly like an HTTP response).

use std::sync::{Arc, Mutex};

use eframe::egui;

/// Script polled against the page: the rendered HTML once *this* thread
/// page is showing (its path matches, its title heading present, the
/// challenge interstitial gone), or "" while the challenge is still up,
/// the page is still loading, or the user has navigated elsewhere in the
/// pane. The path check matters: without it, wandering to another thread
/// would hand back that thread's page to be applied to this game.
fn extract_script(expected_url: &str) -> String {
    // Canonical thread paths end in '/'; ensuring the trailing slash also
    // stops a prefix collision between thread ids (.1 vs .12).
    let path = reqwest::Url::parse(expected_url).map_or_else(
        |_| String::new(),
        |url| {
            let mut path = url.path().to_string();
            if !path.ends_with('/') {
                path.push('/');
            }
            path
        },
    );
    let path_json = serde_json::to_string(&path).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "(() => {{ const ready = location.pathname.startsWith({path_json}) && !!document.querySelector('h1.p-title-value') && !document.title.startsWith('Just a moment'); return ready ? document.documentElement.outerHTML : ''; }})()"
    )
}

/// The egui id of the verification pane's embedded view, shared between the
/// widget that reserves its rect (`ui`) and the `output_hook` that moves the
/// native view into that rect.
pub fn view_id() -> egui::Id {
    egui::Id::unique("z95-verify-webview")
}

/// Whether the version the runtime registered counts as installed: a present
/// `pv` value that is neither empty nor "0.0.0.0" (Microsoft's documented
/// detection rule).
fn pv_present(pv: Option<&str>) -> bool {
    matches!(pv, Some(v) if !v.trim().is_empty() && v.trim() != "0.0.0.0")
}

/// Whether the WebView2 Runtime is installed on this machine. Off Windows
/// there is no WebView2, so this is always false and the whole verification
/// feature is unavailable (see the module docs).
pub fn runtime_available() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        use winreg::RegKey;

        fn pv(hive: winreg::HKEY, path: &str) -> Option<String> {
            RegKey::predef(hive)
                .open_subkey(path)
                .and_then(|key| key.get_value::<String, _>("pv"))
                .ok()
        }
        // 64-bit Windows registers the per-machine runtime under WOW6432Node;
        // a 32-bit process (or 32-bit Windows) sees the plain path instead.
        // Trying both costs nothing.
        const MACHINE_KEYS: [&str; 2] = [
            r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
            r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ];
        MACHINE_KEYS
            .iter()
            .any(|path| pv_present(pv(HKEY_LOCAL_MACHINE, path).as_deref()))
            || pv_present(
                pv(
                    HKEY_CURRENT_USER,
                    r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
                )
                .as_deref(),
            )
    }
    #[cfg(not(windows))]
    {
        let _ = pv_present(None);
        false
    }
}

/// One embedded verification browser, created for a single thread page and
/// dropped when its session ends. On Windows this wraps a `wry` WebView2
/// child window inside the app's own window; elsewhere it is an inert stub
/// whose creation always fails (see `runtime_available`).
pub struct BrowserView {
    #[cfg(windows)]
    // Field order is drop order: the webview goes away before its context
    // (whose profile folder the webview writes through), so the context is
    // held purely for ownership — hence the underscore.
    view: wry::WebView,
    #[cfg(windows)]
    _context: wry::WebContext,
    #[cfg(not(windows))]
    _stub: (),
}

impl BrowserView {
    /// Creates the browser showing `url` inside the app window whose native
    /// handle `parent` provides. Starts hidden; `set_bounds_physical` +
    /// `set_visible` (driven by the app's `output_hook`) place it. Err when
    /// the runtime is missing/broken or the profile folder is unusable —
    /// callers surface that and move on; this is only ever a fallback.
    pub fn create(parent: &eframe::EmbeddedViews, url: &str) -> Result<Self, String> {
        #[cfg(windows)]
        {
            let profile_dir = crate::settings::webview_profile_dir();
            std::fs::create_dir_all(&profile_dir)
                .map_err(|e| format!("could not create the browser profile folder: {e}"))?;
            let mut context = wry::WebContext::new(Some(profile_dir));
            let view = wry::WebViewBuilder::new_with_web_context(&mut context)
                .with_url(url)
                .with_visible(false)
                .with_devtools(false)
                .with_navigation_handler(|url| crate::f95::is_f95_https_url(&url))
                .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .build_as_child(parent)
                .map_err(|e| format!("could not open the verification browser: {e}"))?;
            Ok(Self {
                view,
                _context: context,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (parent, url);
            Err("Browser verification is only available on Windows".into())
        }
    }

    /// Places the browser at a physical-pixel rect relative to the app
    /// window's client area (the coordinate space egui reports embedded
    /// views in, scaled by `pixels_per_point`).
    pub fn set_bounds_physical(&self, x: i32, y: i32, width: u32, height: u32) {
        #[cfg(windows)]
        {
            let _ = self.view.set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(x, y).into(),
                size: wry::dpi::PhysicalSize::new(width, height).into(),
            });
        }
        #[cfg(not(windows))]
        {
            let _ = (x, y, width, height);
        }
    }

    /// Shows or hides the browser (hidden whenever its pane is not on
    /// screen this frame).
    pub fn set_visible(&self, visible: bool) {
        #[cfg(windows)]
        {
            let _ = self.view.set_visible(visible);
        }
        #[cfg(not(windows))]
        {
            let _ = visible;
        }
    }

    /// Asks the page for its rendered HTML once it shows `expected_url`'s
    /// thread page (see `extract_script`) and leaves the JSON-serialised
    /// result in `slot` when the engine answers: a quoted string — the HTML
    /// once ready, "" while not. Fire-and-forget; pollers just retry.
    pub fn request_page_html(&self, slot: Arc<Mutex<Option<String>>>, expected_url: &str) {
        #[cfg(windows)]
        {
            let _ = self
                .view
                .evaluate_script_with_callback(&extract_script(expected_url), move |result| {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(result);
                    }
                });
        }
        #[cfg(not(windows))]
        {
            let _ = (slot, expected_url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{extract_script, pv_present};

    #[test]
    fn extract_script_is_bound_to_the_expected_thread_path() {
        // The script only answers on the expected thread's page (trailing
        // slash ensured, so thread ids cannot prefix-collide).
        let script = extract_script("https://f95zone.to/threads/some-game.247448");
        assert!(script.contains("\"/threads/some-game.247448/\""), "{script}");
        assert!(script.contains("location.pathname.startsWith"), "{script}");
        // An unparseable expectation falls back to an empty path (the
        // selector/title checks still gate the answer).
        assert!(extract_script("not a url").contains("\"\""));
    }

    #[test]
    fn runtime_pv_values_are_read_by_microsofts_rule() {
        // Absent, empty and the 0.0.0.0 placeholder all mean "not installed"
        // (Microsoft's detection rule); any real version counts.
        assert!(!pv_present(None));
        assert!(!pv_present(Some("")));
        assert!(!pv_present(Some("  ")));
        assert!(!pv_present(Some("0.0.0.0")));
        assert!(pv_present(Some("159.0.4402.55")));
        assert!(pv_present(Some(" 120.0.1 ")));
    }
}
