//! The verification browser: an embedded WebView2 used to load a thread page
//! a human can get past Cloudflare's challenge, so its rendered HTML can be
//! read when the plain HTTP fetch cannot (see `crate::f95::fetch_thread`) —
//! and, in a search session, to load DuckDuckGo's results page past its own
//! bot check when the plain HTTP search is blocked the same way (see
//! `crate::f95::fetch_thread_link`).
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
//! Containment: top-level navigations are restricted to HTTPS on the one
//! site the session is about — f95zone.to for a thread page, DuckDuckGo for
//! a search page — new windows and downloads are denied, devtools are off,
//! and the only thing read back is the rendered page HTML (size-capped by
//! the caller, then parsed and sanitised exactly like an HTTP response).
//!
//! Sessions start *hidden*: a blocked HTTP request does not mean a human
//! is needed — the browser's regular user-agent/profile usually loads the
//! page (or passes an automatic JS challenge) entirely on its own. The
//! caller polls a probe script (`ready` / `challenge` / `blocked` /
//! `loading`) and only shows the window once a challenge has persisted,
//! i.e. the user is actually stuck at a captcha; if the page becomes
//! ready first, the window never appears at all. A `blocked` answer (a
//! hard block page offering no solvable check) fails the session at once
//! instead of leaving it hanging on a dead end.

use std::sync::{Arc, Mutex};

use eframe::egui;

/// Script polled against the page: the rendered HTML once *this* thread
/// page is showing (its path matches, its title heading present, the
/// challenge interstitial gone), or "" while the challenge is still up,
/// the page is still loading, or the user has navigated elsewhere in the
/// pane. The path check matters: without it, wandering to another thread
/// would hand back that thread's page to be applied to this game.
/// The expected thread page's path as a JSON string literal for embedding
/// in probe/extract scripts. Canonical thread paths end in '/'; ensuring
/// the trailing slash also stops a prefix collision between thread ids
/// (.1 vs .12).
fn thread_path_json(expected_url: &str) -> String {
    // An unparseable expected URL must yield a path that can never match
    // ("" would make `startsWith("")` vacuously true on every page).
    let path = reqwest::Url::parse(expected_url).map_or_else(
        |_| "\u{0}z95-invalid-thread".to_string(),
        |url| {
            let mut path = url.path().to_string();
            if !path.ends_with('/') {
                path.push('/');
            }
            path
        },
    );
    serde_json::to_string(&path).unwrap_or_else(|_| "\"\\u0000z95-invalid-thread\"".to_string())
}

/// JS host check for thread pages: exact F95Zone hosts only (a suffix
/// check would accept lookalikes like `evilsite-f95zone.to`).
const THREAD_HOST_CHECK: &str =
    "['f95zone.to', 'www.f95zone.to'].includes(location.hostname)";

fn extract_script(expected_url: &str) -> String {
    let path_json = thread_path_json(expected_url);
    format!(
        "(() => {{ const ready = {THREAD_HOST_CHECK} && location.pathname.startsWith({path_json}) && !!document.querySelector('h1.p-title-value') && !document.title.startsWith('Just a moment'); return ready ? document.documentElement.outerHTML : ''; }})()"
    )
}

/// Script classifying a thread page for the hidden-first flow (see the
/// module docs): `ready` (the same conditions `extract_script` requires),
/// `blocked` (Cloudflare's hard block page — "You are unable to access… /
/// Why have I been blocked?" — offers no solvable check, so the caller
/// fails fast instead of waiting out the session), `challenge`
/// (Cloudflare's interstitial is showing), or `loading`
/// (anything else — still navigating, blank, wandered off).
fn thread_probe_script(expected_url: &str) -> String {
    let path_json = thread_path_json(expected_url);
    format!(
        "(() => {{ if ({THREAD_HOST_CHECK} && location.pathname.startsWith({path_json}) && !!document.querySelector('h1.p-title-value') && !document.title.startsWith('Just a moment')) return 'ready'; \
         const text = document.body ? document.body.innerText : ''; \
         if (text.includes('You are unable to access') || text.includes('Why have I been blocked?') || document.title.startsWith('Attention Required')) return 'blocked'; \
         const challenge = document.title.startsWith('Just a moment') || !!document.querySelector('iframe[src*=\"challenges.cloudflare.com\"], .cf-challenge, #challenge-form'); \
         return challenge ? 'challenge' : 'loading'; }})()"
    )
}

/// Script polled against a *search* page: the rendered HTML once
/// DuckDuckGo's results are showing (result links — or the results
/// container of a no-hit page — present, and neither its anomaly bot-check
/// nor a Cloudflare challenge still up), or "" while the check is still
/// being solved. Mirrors `search_was_blocked` in `crate::f95` (the
/// `anomaly-modal` marker), which the caller also re-checks on whatever
/// HTML this returns.
fn search_extract_script() -> &'static str {
    "(() => { const blocked = !!document.querySelector('[class*=\"anomaly\"]') || document.title.startsWith('Just a moment'); \
     const ready = ['duckduckgo.com', 'html.duckduckgo.com'].includes(location.hostname) && !blocked && \
     (!!document.querySelector('a.result__a') || !!document.querySelector('#links, .results')); \
     return ready ? document.documentElement.outerHTML : ''; })()"
}

/// Script classifying a search page for the hidden-first flow (see the
/// module docs): `ready` (the same conditions
/// `search_extract_script` requires), `blocked` (a hard block page with
/// no solvable check, as in `thread_probe_script`), `challenge`
/// (DuckDuckGo's anomaly bot-check, or a Cloudflare interstitial, is
/// showing), or `loading`.
fn search_probe_script() -> &'static str {
    "(() => { const challenged = !!document.querySelector('[class*=\"anomaly\"]') || document.title.startsWith('Just a moment'); \
     const ready = ['duckduckgo.com', 'html.duckduckgo.com'].includes(location.hostname) && !challenged && \
     (!!document.querySelector('a.result__a') || !!document.querySelector('#links, .results')); \
     if (ready) return 'ready'; \
     const text = document.body ? document.body.innerText : ''; \
     if (text.includes('You are unable to access') || text.includes('Why have I been blocked?') || document.title.startsWith('Attention Required')) return 'blocked'; \
     return challenged ? 'challenge' : 'loading'; })()"
}

/// Whether a verification browser may navigate to `candidate`: search
/// sessions stay on DuckDuckGo's HTTPS search pages; thread sessions stay
/// on F95Zone thread pages (plus Cloudflare's own challenge paths on the
/// same host). The whole-domain allowance this replaced let a shown
/// browser wander the persistent profile to login/logout/account pages.
/// Applied to the initial URL as well as every navigation.
fn navigation_allowed(search: bool, candidate: &str) -> bool {
    if search {
        crate::f95::is_duckduckgo_https_url(candidate)
    } else {
        crate::f95::is_f95_https_url(candidate)
            && reqwest::Url::parse(candidate).is_ok_and(|parsed| {
                let path = parsed.path();
                path.starts_with("/threads/") || path.starts_with("/cdn-cgi/")
            })
    }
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

/// One embedded verification browser, created for a single page (a thread
/// page, or a DuckDuckGo search page) and dropped when its session ends.
/// On Windows this wraps a `wry` WebView2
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
    /// Last bounds/visibility actually forwarded to wry. The app's
    /// `output_hook` runs every frame, and wry's `set_visible(true)` is a
    /// `ShowWindow(SW_SHOW)`, which *activates* the child window: repeating
    /// it every frame keeps stealing activation from the root window, and
    /// egui then surrenders keyboard focus (a text field's selection
    /// highlight vanishes the moment it is clicked into). Forwarding only
    /// transitions — and handing focus back to the root window on each
    /// transition (see `set_visible`) — avoids that entirely.
    #[cfg(windows)]
    last_bounds: std::cell::Cell<Option<(i32, i32, u32, u32)>>,
    #[cfg(windows)]
    last_visible: std::cell::Cell<bool>,
    #[cfg(not(windows))]
    _stub: (),
}

/// Returns OS keyboard focus to the root window before the child
/// window is destroyed: if the webview held focus when its session
/// ended (the page became ready while the user was interacting with
/// it), destroying the focused child leaves activation in limbo and
/// the egui window can stay "unfocused" (no focus highlight/caret in
/// text fields). Explicitly focusing the parent first — while the
/// view is still alive — settles it on the root window. Harmless when
/// the user has meanwhile switched to another app: SetFocus simply
/// fails then, and the result is ignored.
#[cfg(windows)]
impl Drop for BrowserView {
    fn drop(&mut self) {
        let _ = self.view.focus_parent();
    }
}

impl BrowserView {
    /// Creates the browser showing `url` inside the app window whose native
    /// handle `parent` provides. Starts hidden; `set_bounds_physical` +
    /// `set_visible` (driven by the app's `output_hook`) place it. Err when
    /// the runtime is missing/broken or the profile folder is unusable —
    /// callers surface that and move on; this is only ever a fallback.
    pub fn create(parent: &eframe::EmbeddedViews, url: &str) -> Result<Self, String> {
        Self::create_inner(parent, url, false)
    }

    /// Creates the browser showing a DuckDuckGo *search* page (see
    /// `create`): navigations are confined to DuckDuckGo's own HTTPS search
    /// pages instead of F95Zone, so a human can pass its bot check and the
    /// rendered results can be read back (see `request_search_html`).
    pub fn create_search(parent: &eframe::EmbeddedViews, url: &str) -> Result<Self, String> {
        Self::create_inner(parent, url, true)
    }

    fn create_inner(
        parent: &eframe::EmbeddedViews,
        url: &str,
        search: bool,
    ) -> Result<Self, String> {
        // Validate the initial URL too — containment must not rest solely
        // on the navigation handler, which never sees the first load.
        if !navigation_allowed(search, url) {
            return Err("refusing to open the verification browser on a disallowed address".into());
        }
        #[cfg(windows)]
        {
            // On GNU x86-64 builds the WebView2 loader entry points are
            // defined by our runtime-load shim (see `webview2_loader`);
            // reference them so they cannot be discarded as dead code.
            #[cfg(all(target_env = "gnu", target_arch = "x86_64"))]
            crate::webview2_loader::ensure_linked();
            let profile_dir = crate::settings::webview_profile_dir();
            std::fs::create_dir_all(&profile_dir)
                .map_err(|e| format!("could not create the browser profile folder: {e}"))?;
            let mut context = wry::WebContext::new(Some(profile_dir));
            let view = wry::WebViewBuilder::new_with_web_context(&mut context)
                .with_url(url)
                .with_visible(false)
                // Wry defaults to focused: creation would MoveFocus into
                // the (hidden) controller and steal OS keyboard focus
                // from the egui window. The browser takes focus only
                // when the user clicks into it (the container window
                // forwards WM_SETFOCUS then).
                .with_focused(false)
                .with_devtools(false)
                .with_navigation_handler(move |url| navigation_allowed(search, &url))
                .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .build_as_child(parent)
                .map_err(|e| format!("could not open the verification browser: {e}"))?;
            Ok(Self {
                view,
                _context: context,
                // Created with `with_visible(false)` and no bounds yet:
                // the first forwarded call from `output_hook` always
                // differs from these initials.
                last_bounds: std::cell::Cell::new(None),
                last_visible: std::cell::Cell::new(false),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (parent, url, search);
            Err("Browser verification is only available on Windows".into())
        }
    }

    /// Places the browser at a physical-pixel rect relative to the app
    /// window's client area (the coordinate space egui reports embedded
    /// views in, scaled by `pixels_per_point`).
    pub fn set_bounds_physical(&self, x: i32, y: i32, width: u32, height: u32) {
        #[cfg(windows)]
        {
            // Forward only changes (see `last_bounds`).
            let bounds = (x, y, width, height);
            if self.last_bounds.replace(Some(bounds)) != Some(bounds) {
                let _ = self.view.set_bounds(wry::Rect {
                    position: wry::dpi::PhysicalPosition::new(x, y).into(),
                    size: wry::dpi::PhysicalSize::new(width, height).into(),
                });
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (x, y, width, height);
        }
    }

    /// Shows or hides the browser (hidden whenever its pane is not on
    /// screen, or the session has not yet reached a stuck challenge — see
    /// the module docs). Only transitions are forwarded (see
    /// `last_visible`).
    pub fn set_visible(&self, visible: bool) {
        #[cfg(windows)]
        {
            if self.last_visible.replace(visible) != visible {
                let _ = self.view.set_visible(visible);
                // `set_visible(true)` is a ShowWindow(SW_SHOW), which
                // *activates* the child window: the root window then
                // loses OS keyboard focus, egui reports the viewport
                // unfocused, and focused text fields lose their focus
                // highlight (and caret) even though egui still holds
                // the focus logically. Hand focus straight back to the
                // root window; clicking into the webview focuses it
                // again via the container's WM_SETFOCUS forwarding.
                // Transition-only (like the call above), so a user
                // actually working in the webview is never interrupted.
                let _ = self.view.focus_parent();
            }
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

    /// Asks a search page for its rendered HTML once DuckDuckGo's results
    /// are showing (see `search_extract_script`) and leaves the
    /// JSON-serialised result in `slot` when the engine answers: a quoted
    /// string — the HTML once ready, "" while the bot check is still up.
    /// Fire-and-forget; pollers just retry.
    pub fn request_search_html(&self, slot: Arc<Mutex<Option<String>>>) {
        #[cfg(windows)]
        {
            let _ = self
                .view
                .evaluate_script_with_callback(search_extract_script(), move |result| {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(result);
                    }
                });
        }
        #[cfg(not(windows))]
        {
            let _ = slot;
        }
    }

    /// Asks a thread page how far it has got (see `thread_probe_script`)
    /// and leaves the JSON-serialised answer (`"ready"` / `"blocked"` /
    /// `"challenge"` / `"loading"`) in `slot` when the engine answers.
    /// Fire-and-forget;
    /// pollers just retry. This is what lets a session stay hidden until
    /// a challenge is actually stuck (see the module docs).
    pub fn request_thread_probe(&self, slot: Arc<Mutex<Option<String>>>, expected_url: &str) {
        #[cfg(windows)]
        {
            let _ = self
                .view
                .evaluate_script_with_callback(&thread_probe_script(expected_url), move |result| {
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

    /// Asks a search page how far it has got (see
    /// `search_probe_script`) and leaves the JSON-serialised answer in
    /// `slot` when the engine answers. Fire-and-forget; pollers just
    /// retry.
    pub fn request_search_probe(&self, slot: Arc<Mutex<Option<String>>>) {
        #[cfg(windows)]
        {
            let _ = self
                .view
                .evaluate_script_with_callback(search_probe_script(), move |result| {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(result);
                    }
                });
        }
        #[cfg(not(windows))]
        {
            let _ = slot;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        extract_script,
        navigation_allowed,
        pv_present,
        search_extract_script,
        search_probe_script,
        thread_probe_script,
    };

    #[test]
    fn extract_script_is_bound_to_the_expected_thread_path() {
        // The script only answers on the expected thread's page (trailing
        // slash ensured, so thread ids cannot prefix-collide).
        let script = extract_script("https://f95zone.to/threads/some-game.247448");
        assert!(script.contains("\"/threads/some-game.247448/\""), "{script}");
        assert!(script.contains("location.pathname.startsWith"), "{script}");
        // The host check is exact-match, not a suffix check a lookalike
        // host could satisfy.
        assert!(
            script.contains("['f95zone.to', 'www.f95zone.to'].includes(location.hostname)"),
            "{script}"
        );
        assert!(!script.contains("endsWith"), "{script}");
        // An unparseable expectation must never match any page path
        // (an empty startsWith needle would be vacuously true everywhere).
        let invalid = extract_script("not a url");
        assert!(!invalid.contains("\"\""), "{invalid}");
        assert!(invalid.contains("z95-invalid-thread"), "{invalid}");
    }

    #[test]
    fn search_extract_script_waits_for_results_past_the_bot_check() {
        // The script only answers on DuckDuckGo's own pages, with the
        // anomaly bot-check (and any Cloudflare challenge) gone and either
        // result links or the results container present.
        let script = search_extract_script();
        // Exact-host list, never a suffix check (`evilduckduckgo.com`
        // ends with duckduckgo.com too).
        assert!(
            script.contains("['duckduckgo.com', 'html.duckduckgo.com'].includes(location.hostname)"),
            "{script}"
        );
        assert!(!script.contains("endsWith"), "{script}");
        assert!(script.contains("anomaly"), "{script}");
        assert!(script.contains("Just a moment"), "{script}");
        assert!(script.contains("a.result__a"), "{script}");
        assert!(script.contains("#links"), "{script}");
    }

    #[test]
    fn probe_scripts_classify_ready_challenge_and_loading() {
        // The thread probe is bound to the expected thread path and
        // distinguishes Cloudflare's interstitial from a page still
        // loading — the distinction the hidden-first flow keys on.
        let thread = thread_probe_script("https://f95zone.to/threads/some-game.247448");
        assert!(thread.contains("\"/threads/some-game.247448/\""), "{thread}");
        assert!(thread.contains("h1.p-title-value"), "{thread}");
        assert!(thread.contains("challenges.cloudflare.com"), "{thread}");
        assert!(thread.contains("Why have I been blocked?"), "{thread}");
        assert!(thread.contains("'blocked'"), "{thread}");
        assert!(thread.contains("'challenge'"), "{thread}");
        assert!(thread.contains("'loading'"), "{thread}");
        assert!(thread.contains("'ready'"), "{thread}");

        // The search probe mirrors `search_extract_script`'s readiness
        // conditions and reports the anomaly bot-check as a challenge.
        let search = search_probe_script();
        assert!(search.contains("a.result__a"), "{search}");
        assert!(search.contains("anomaly"), "{search}");
        assert!(search.contains("Why have I been blocked?"), "{search}");
        assert!(search.contains("'blocked'"), "{search}");
        assert!(search.contains("'challenge'"), "{search}");
        assert!(search.contains("'loading'"), "{search}");
        assert!(search.contains("'ready'"), "{search}");
    }

    #[test]
    fn navigation_is_confined_to_thread_and_search_paths() {
        // Thread sessions: thread pages and Cloudflare's own paths only —
        // no login/logout/account wandering in the persistent profile.
        assert!(navigation_allowed(false, "https://f95zone.to/threads/game.1/"));
        assert!(navigation_allowed(false, "https://f95zone.to/cdn-cgi/challenge-platform/x"));
        assert!(!navigation_allowed(false, "https://f95zone.to/login/"));
        assert!(!navigation_allowed(false, "https://f95zone.to/logout/"));
        assert!(!navigation_allowed(false, "https://evil.example/threads/game.1/"));
        // Search sessions: DuckDuckGo HTTPS only.
        assert!(navigation_allowed(true, "https://html.duckduckgo.com/html/?q=x"));
        assert!(!navigation_allowed(true, "https://f95zone.to/threads/game.1/"));
        assert!(!navigation_allowed(true, "https://evilduckduckgo.com/html/"));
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
