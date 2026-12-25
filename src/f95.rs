//! F95Zone access. Thread pages are fetched only from HTTPS addresses on f95zone.to,
//! and redirects there are followed only when they stay on that host. Responses are
//! size-limited and checked, and the text taken from them is sanitised before display.
//!
//! Thread-link *discovery* is the one exception: F95Zone's own search returns its
//! login page to unauthenticated clients, so finding a thread by game name goes
//! through a web search restricted to `site:f95zone.to/threads`. Nothing from the
//! search page is trusted — every candidate address is revalidated as a canonical
//! F95Zone thread URL and matched against the game name before it can be stored.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use reqwest::blocking::{Client, ClientBuilder};
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
use reqwest::Url;
use scraper::{Html, Selector};

use crate::model::{sanitize, PLATFORM_TAGS};

const USER_AGENT: &str = "z95/1.0 (personal use; manual checks only)";
const ALLOWED_HOST: &str = "f95zone.to";
const ALLOWED_HOST_WWW: &str = "www.f95zone.to";
const THREAD_PATH_PREFIX: &str = "/threads/";
const MAX_REDIRECTS: usize = 3;
/// Size cap for response bodies (and for pages read back from the
/// verification browser, which are held to the same limit).
pub(crate) const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TITLE_CHARS: usize = 200;
const MAX_VERSION_CHARS: usize = 40;

/// How long a request may take before it is given up on (both clients).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Most thread ids the version checker accepts in one request: 101 or more
/// is rejected with HTTP 400 ("Invalid threads data or >100", verified
/// against the live endpoint), the same batch size its own listing pages
/// ask for. Bulk callers chunk to this.
pub const SAM_MAX_IDS: usize = 100;

/// DuckDuckGo HTML search endpoint used to discover thread links (F95Zone's
/// own search needs a login; see the module docs).
const SEARCH_URL: &str = "https://html.duckduckgo.com/html/";

/// Site restriction prepended to every discovery search query.
const SEARCH_SITE_QUERY: &str = "site:f95zone.to/threads";

#[derive(Debug, Clone)]
pub struct ThreadInfo {
    /// The thread title, e.g. "Some Game [v0.6] [Developer]". Empty when the
    /// version came from the website's checker alone and the thread page was
    /// never fetched (see `fetch_thread`); callers must not read that as a
    /// cleared title.
    pub title: String,
    /// The current version as set by the website itself: the version F95Zone
    /// tracks for the thread (see `fetch_sam_version`), falling back to the
    /// starter post's `Version:` field, and only then to the title bracket.
    /// Titles are poster-typed and frequently stale; the tracked version is not.
    pub version: Option<String>,
}

/// A thread found by searching for a game's name, before it is trusted.
#[derive(Debug, Clone)]
pub struct ThreadCandidate {
    pub title: String,
    /// Canonical `https://f95zone.to/threads/<slug>/` address (already validated).
    pub url: String,
}

/// Whether an address string is an HTTPS address on F95Zone (see
/// `is_f95_https`). Used to confine the verification browser (see
/// `crate::webview`) to the site.
pub fn is_f95_https_url(input: &str) -> bool {
    Url::parse(input).is_ok_and(|url| is_f95_https(&url))
}

/// True for an HTTPS address on F95Zone with no embedded credentials and no unusual port.
fn is_f95_https(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(url.host_str(), Some(h) if h == ALLOWED_HOST || h == ALLOWED_HOST_WWW)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.port(), None | Some(443))
}

/// Whether an address string is an HTTPS address on DuckDuckGo's search
/// pages. Used to confine the embedded browser's *search* sessions (see
/// `crate::webview`) to the search site, exactly as thread sessions are
/// confined to F95Zone.
pub fn is_duckduckgo_https_url(input: &str) -> bool {
    Url::parse(input).is_ok_and(|url| {
        url.scheme() == "https"
            && matches!(url.host_str(), Some(h) if h == "duckduckgo.com" || h == "html.duckduckgo.com")
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.port(), None | Some(443))
    })
}

/// Prefix of every "the search itself was blocked" error `fetch_thread_link`
/// produces (DuckDuckGo serving an HTTP 403/429 or its bot-check page to the
/// plain HTTP client). The app matches on it to automatically resume the
/// search in the embedded browser, where the user passes the check and the
/// results are read back without any further action (see
/// `crate::app`'s result polling).
pub(crate) const SEARCH_BLOCKED_PREFIX: &str = "DuckDuckGo blocked the search";

/// Whether a find-link error means DuckDuckGo's bot protection stopped the
/// search request itself, as opposed to a genuine no-match or a failed
/// candidate verification.
pub(crate) fn is_search_blocked_error(error: &str) -> bool {
    error.starts_with(SEARCH_BLOCKED_PREFIX)
}

/// Whether a thread-check error means Cloudflare challenged the thread
/// page scrape (HTTP 403, with or without `blocked_page_error`'s
/// explanation), as opposed to a network failure or a semantic rejection.
/// The app matches on it to automatically resume the check in the embedded
/// browser, where the user passes the challenge and the page is read back.
pub(crate) fn is_page_blocked_error(error: &str) -> bool {
    error.starts_with("HTTP 403") || error.contains("Cloudflare challenged")
}

/// The DuckDuckGo search address for `name` (see `SEARCH_URL`), shared by
/// the HTTP search (`fetch_thread_link`) and the embedded-browser search
/// session that solves a blocked search (see `crate::webview`).
pub(crate) fn search_url(name: &str) -> Result<Url, String> {
    let mut search =
        Url::parse(SEARCH_URL).map_err(|_| "could not build the search address".to_string())?;
    search
        .query_pairs_mut()
        .append_pair("q", &format!("{SEARCH_SITE_QUERY} {name}"));
    Ok(search)
}

/// Accepts a thread address typed by the user, with or without a scheme, and returns the
/// canonical https form. Returns None for anything that is not a thread on F95Zone.
pub fn normalize_thread_url(input: &str) -> Option<String> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }
    let candidate = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };

    let mut url = Url::parse(&candidate).ok()?;
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    if is_f95_https(&url) && url.path().starts_with(THREAD_PATH_PREFIX) {
        // Canonicalise: drop query/fragment and any `/page-N` (or deeper)
        // suffix, so a stored/manual link always denotes the thread's
        // first page (its starter post), never a later reply page.
        let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
        if segments.next()? != "threads" {
            return None;
        }
        let slug = segments.next()?;
        Some(format!("https://{ALLOWED_HOST}/threads/{slug}/"))
    } else {
        None
    }
}

/// Parses a stored thread address and checks it, returning an error message if it isn't safe.
fn parse_thread(input: &str) -> Result<Url, String> {
    let url = Url::parse(input.trim()).map_err(|_| "The thread URL is not valid".to_string())?;
    if is_f95_https(&url) && url.path().starts_with(THREAD_PATH_PREFIX) {
        Ok(url)
    } else {
        Err("The thread URL must be an https://f95zone.to/threads/ address".into())
    }
}

/// Redirects are followed only to F95Zone over HTTPS. Anything else stops the request.
fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if is_f95_https(attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Configuration shared by both clients (thread fetching and link search);
/// they differ only in redirect policy, passed in by the caller.
fn client_builder(redirect: Policy) -> ClientBuilder {
    Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(redirect)
        .https_only(true)
}

pub fn build_client() -> Result<Client, String> {
    client_builder(redirect_policy())
        .build()
        .map_err(|e| e.to_string())
}

pub fn fetch_thread(client: &Client, input: &str) -> Result<ThreadInfo, String> {
    let url = parse_thread(input)?;
    let thread_id = thread_id_from_url(&url);

    // The version the website itself tracks for this thread comes first: it
    // is the most reliable source (see `ThreadInfo::version`), and it is also
    // the only one that still works. Thread *pages* are behind a Cloudflare
    // managed challenge (`Cf-Mitigated: challenge`, HTTP 403 "Just a
    // moment...") for every non-browser client — a browser User-Agent and
    // browser headers do not pass it, because passing needs the JavaScript
    // challenge a browser runs — while the checker endpoint answers any
    // client. Scraping the page first therefore failed every check before
    // this lookup was ever reached; asking it first also halves the requests
    // (one per check instead of two) for tracked threads. A tracked version
    // is returned without fetching the page, so its title is empty and
    // semantic page checks do not run: the checker tracks game threads only
    // (mod, translation-request and upcoming threads answer "Thread not
    // found"), so a version from it is itself the verification.
    let mut sam_checked = false;
    if let Some(id) = thread_id {
        sam_checked = true;
        // Only a *definitive* miss (the checker answered successfully and
        // this id is absent/"Unknown") falls back to scraping the page.
        // A failed checker request (timeout, 429, 503, garbled body) is
        // reported as itself: falling back would turn one failed request
        // into a scrape against the very Cloudflare challenge the page
        // path exists to avoid, and would mislabel "you are offline" as
        // a Cloudflare block.
        match fetch_sam_version(client, id) {
            Ok(Some(version)) => {
                return Ok(ThreadInfo {
                    title: String::new(),
                    version: Some(version),
                });
            }
            Ok(None) => {}
            Err(e) => return Err(format!("version tracker check failed: {e}")),
        }
    }

    // Untracked by the checker (or no thread id to ask with): fall back to
    // scraping the page for its title and starter-post/title version, with
    // the semantic thread-type checks that only the page can provide.
    fetch_thread_page(client, &url).map_err(|e| blocked_page_error(e, sam_checked))
}

/// Batch version of `fetch_thread` for the "check confirmed games" sweep:
/// one checker request per `SAM_MAX_IDS` distinct thread ids (instead of one
/// per game), then a page scrape only for games the tracker yielded no
/// version for. Each game's result is handed to `on_result` (game id plus
/// its `fetch_thread`-equivalent outcome) as soon as it is known — parse
/// failures first, then tracker hits, then page fallbacks — so a long batch
/// updates game by game instead of all at the end. `pace` is called before
/// every network request after the first (the caller supplies its usual
/// between-requests pause; checked here so chunk and fallback requests are
/// paced alike). Returns false without checking further when `on_result`
/// returns false (the receiver has gone away).
pub fn fetch_threads(
    client: &Client,
    threads: &[(u64, String)],
    pace: &dyn Fn(),
    on_result: &mut dyn FnMut(u64, Result<ThreadInfo, String>) -> bool,
) -> bool {
    struct Entry {
        id: u64,
        parsed: Result<Url, String>,
    }
    let entries: Vec<Entry> = threads
        .iter()
        .map(|(id, url)| Entry {
            id: *id,
            parsed: parse_thread(url),
        })
        .collect();

    // Unparseable addresses need no network at all.
    for entry in &entries {
        if let Err(message) = &entry.parsed
            && !on_result(entry.id, Err(message.clone()))
        {
            return false;
        }
    }

    // Distinct thread ids, first-seen order (two games can share a thread).
    let mut seen = HashSet::new();
    let mut thread_ids = Vec::new();
    for entry in &entries {
        if let Ok(url) = &entry.parsed
            && let Some(thread_id) = thread_id_from_url(url)
            && seen.insert(thread_id)
        {
            thread_ids.push(thread_id);
        }
    }

    // Tracker sweep, one chunk request at a time, reporting each chunk's
    // hits before asking for the next chunk so a large batch streams in
    // instead of landing all at once at the end. A failed chunk (network,
    // HTTP error) yields no versions for its ids, exactly as a failed single
    // lookup does in `fetch_thread`: those games fall through to the page
    // scrape below.
    let mut tracked: HashMap<u64, String> = HashMap::new();
    // Ids whose chunk request *failed*: they get that error as their
    // result, not a page scrape (see `fetch_thread`).
    let mut sam_failed: HashSet<u64> = HashSet::new();
    let mut first_request = true;
    for chunk in thread_ids.chunks(SAM_MAX_IDS) {
        if first_request {
            first_request = false;
        } else {
            pace();
        }
        match fetch_sam_versions(client, chunk) {
            Ok(versions) => {
                for entry in &entries {
                    if let Ok(url) = &entry.parsed
                        && let Some(thread_id) = thread_id_from_url(url)
                        && let Some(version) = versions.get(&thread_id)
                        && !on_result(
                            entry.id,
                            Ok(ThreadInfo {
                                title: String::new(),
                                version: Some(version.clone()),
                            }),
                        )
                    {
                        return false;
                    }
                }
                tracked.extend(versions);
            }
            Err(e) => {
                sam_failed.extend(chunk.iter().copied());
                let message = format!("version tracker check failed: {e}");
                for entry in &entries {
                    if let Ok(url) = &entry.parsed
                        && let Some(thread_id) = thread_id_from_url(url)
                        && chunk.contains(&thread_id)
                        && !on_result(entry.id, Err(message.clone()))
                    {
                        return false;
                    }
                }
            }
        }
    }

    // Tracker misses (and id-less addresses): the page scrape, as in
    // `fetch_thread`, paced like every other request. Ids whose tracker
    // chunk failed were already reported with that error above.
    // Circuit breaker: after a few consecutive Cloudflare challenges in
    // the fallbacks, stop scraping — every further page will meet the
    // same challenge, and hammering it only prolongs the block. The
    // remaining games get the challenge error without a request.
    let mut consecutive_challenges = 0usize;
    for entry in &entries {
        if let Ok(url) = &entry.parsed {
            let thread_id = thread_id_from_url(url);
            if thread_id.is_some_and(|id| tracked.contains_key(&id) || sam_failed.contains(&id)) {
                continue;
            }
            if consecutive_challenges >= 3 {
                let result = Err(blocked_page_error(
                    "HTTP 403 Forbidden".into(),
                    thread_id.is_some(),
                ));
                if !on_result(entry.id, result) {
                    return false;
                }
                continue;
            }
            if first_request {
                first_request = false;
            } else {
                pace();
            }
            let result = fetch_thread_page(client, url)
                .map_err(|e| blocked_page_error(e, thread_id.is_some()));
            if result
                .as_ref()
                .is_err_and(|e| is_page_blocked_error(e))
            {
                consecutive_challenges += 1;
            } else {
                consecutive_challenges = 0;
            }
            if !on_result(entry.id, result) {
                return false;
            }
        }
    }
    true
}

/// Adds the reason to a thread-page failure when the tracker has already
/// yielded no version — a bare "HTTP 403 Forbidden" would leave the user
/// guessing at a ban or a bad link. The `HTTP …` prefix is kept
/// (`is_request_error` matches on it).
fn blocked_page_error(error: String, sam_checked: bool) -> String {
    if sam_checked && error.starts_with("HTTP 403") {
        format!(
            "{error} — Cloudflare challenged the thread page (it requires a browser \
             session), and F95Zone's version tracker yielded no version for this thread"
        )
    } else {
        error
    }
}

/// Fetches and parses one thread page, refusing threads that are not the
/// game's own thread: translation requests, mods, and upcoming-game
/// announcements (see `is_translation_request`, `is_mod_thread_page` and
/// `is_upcoming_thread`). A stored or manually entered link to one of those
/// must never be scraped for a version.
fn fetch_thread_page(client: &Client, url: &Url) -> Result<ThreadInfo, String> {
    let response = client
        .get(url.clone())
        .send()
        .map_err(|e| format!("request failed: {e}"))?;
    // The address actually landed on (after any host-confined redirects):
    // a redirect to a *different* thread id must not be read as this
    // thread's page.
    let final_url = response.url().clone();
    let html = read_html_response(response)?;
    if let (Some(want), Some(got)) = (thread_id_from_url(url), thread_id_from_url(&final_url))
        && want != got
    {
        return Err("The thread address redirected to a different thread".into());
    }
    thread_info_from_html(&html, final_url.as_str())
}

/// Parses a fetched thread page (however it was fetched — HTTP, or the
/// verification browser in `crate::webview` after the user passes the
/// Cloudflare challenge), refusing threads that are not the game's own
/// thread: translation requests, mods, and upcoming-game announcements
/// (see `is_translation_request`, `is_mod_thread_page` and
/// `is_upcoming_thread`). A stored or manually entered link to one of those
/// must never be scraped for a version.
pub fn thread_info_from_html(html: &str, address: &str) -> Result<ThreadInfo, String> {
    let info = parse_thread_page(html)?;

    if is_translation_request(&info.title, address) {
        return Err("That thread is a translation request, not a game thread".into());
    }
    if is_mod_thread_page(&info.title, html) {
        return Err("That thread is a mod, not a game thread".into());
    }
    if is_upcoming_thread(&info.title, address) {
        return Err("That thread is upcoming (unreleased), not a game thread".into());
    }
    Ok(info)
}

/// The numeric thread id from a thread URL's `<slug>.<id>` segment.
/// Only the segment directly under `/threads/` counts (page-2 style
/// suffixes after it are ignored): accepting an id from any later
/// segment would let a path like `/threads/foo.999/1697` make the
/// version tracker answer for 1697 and attribute its version to this URL.
fn thread_id_from_url(url: &Url) -> Option<u64> {
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
    if segments.next()? != "threads" {
        return None;
    }
    let slug = segments.next()?;
    let id = slug.rsplit('.').next()?;
    if !slug.contains('.') {
        return None;
    }
    id.parse::<u64>().ok()
}

/// The versions F95Zone itself tracks for threads, from its checker
/// endpoint: `GET /sam/checker.php?threads=<id>,<id>,…` →
/// `{"status":"ok","msg":{"<id>":"v1.2",…}}`, with one entry per tracked
/// thread among those asked (untracked ids are simply absent). The caller
/// chunks to `SAM_MAX_IDS`; asking for more is rejected by the site (HTTP
/// 400). An empty `ids` makes no request.
pub fn fetch_sam_versions(
    client: &Client,
    ids: &[u64],
) -> Result<HashMap<u64, String>, String> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let joined = ids
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut endpoint = Url::parse("https://f95zone.to/sam/checker.php")
        .map_err(|_| "could not build the version checker address".to_string())?;
    endpoint.query_pairs_mut().append_pair("threads", &joined);

    let response = client
        .get(endpoint)
        .send()
        .map_err(|e| format!("version request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let body = read_body_limited(response)?;
    parse_sam_versions(&body)
}

/// The version F95Zone itself tracks for one thread (see `fetch_sam_versions`
/// with a single id). Returns Ok(None) when the thread is untracked or its
/// version is "Unknown".
fn fetch_sam_version(client: &Client, thread_id: u64) -> Result<Option<String>, String> {
    Ok(fetch_sam_versions(client, &[thread_id])?.remove(&thread_id))
}

/// Extracts every usable tracked version from a checker response body.
/// A body that is not a well-formed successful checker response (invalid
/// JSON, non-"ok" status, missing `msg`) is an *error*, not an empty
/// result: an empty map also means "definitively untracked", and
/// conflating the two made a garbled/503 body look like a miss. Entries
/// with an unparseable id, a non-string or empty version, or the
/// "Unknown" sentinel are skipped (untracked threads have no entry at
/// all, but a tracked-then-removed one can still carry the sentinel).
fn parse_sam_versions(body: &str) -> Result<HashMap<u64, String>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "version checker returned an unexpected response".to_string())?;
    if value.get("status").and_then(|v| v.as_str()) != Some("ok") {
        return Err("version checker returned an unexpected response".into());
    }
    let Some(msg) = value.get("msg").and_then(|v| v.as_object()) else {
        return Err("version checker returned an unexpected response".into());
    };
    Ok(msg
        .iter()
        .filter_map(|(key, value)| {
            let thread_id: u64 = key.parse().ok()?;
            let version = value.as_str()?.trim();
            if version.is_empty() || version == "Unknown" {
                return None;
            }
            Some((thread_id, limit(&sanitize(version), MAX_VERSION_CHARS)))
        })
        .collect())
}

/// Checks a response is a successful HTML page and reads it, size-limited so a
/// huge response can't exhaust memory.
fn read_html_response(response: reqwest::blocking::Response) -> Result<String, String> {
    let status = response.status();
    if !status.is_success() {
        // Name rate-limiting and Cloudflare mitigation from the headers
        // instead of a bare status: a 429 the user can wait out, a
        // Cf-Mitigated challenge the browser session can solve — both
        // were previously indistinguishable from a ban or a bad link.
        let headers = response.headers();
        let header = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        };
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let retry_after = header("retry-after");
            return Err(if retry_after.is_empty() {
                "HTTP 429 Too Many Requests — rate limited, try again later".into()
            } else {
                format!("HTTP 429 Too Many Requests — rate limited, retry after {retry_after}s")
            });
        }
        if header("cf-mitigated").eq_ignore_ascii_case("challenge") {
            return Err(format!(
                "HTTP {status} — Cloudflare challenged the thread page (it requires a browser session)"
            ));
        }
        return Err(format!("HTTP {status}"));
    }

    let is_html = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if !is_html {
        return Err("The page is not an HTML page".into());
    }

    read_body_limited(response)
}

/// Reads a response body up to the size limit, lossily decoded. The size cap
/// keeps a huge response from exhausting memory. A body *over* the limit
/// is a typed error rather than a silent truncation: parsing a prefix as
/// if it were the whole page yields wrong/no data (and can split a
/// multi-byte character).
fn read_body_limited(response: reqwest::blocking::Response) -> Result<String, String> {
    let mut body = Vec::new();
    let mut limited = response.take(MAX_BODY_BYTES + 1);
    limited
        .read_to_end(&mut body)
        .map_err(|e| format!("could not read page: {e}"))?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err("response too large to read".into());
    }

    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Client for the thread-link search. Separate from the thread client because
/// its redirect policy must not be tied to the F95Zone host (the search page
/// itself lives elsewhere); HTTPS-only and limited redirects still apply. The
/// result *links* it parses are never followed — they are revalidated first.
pub fn build_search_client() -> Result<Client, String> {
    client_builder(Policy::limited(MAX_REDIRECTS))
        .build()
        .map_err(|e| e.to_string())
}

/// Searches the web for a game's F95Zone thread and returns the best-matching
/// candidate as a *suggestion* for the user to confirm (matching is generous —
/// see `ranked_thread_matches` — so a wrong suggestion is possible and must never
/// be stored unchecked), or an error if nothing plausibly matches the name.
/// Translation-request, mod and upcoming-game threads are never suggested:
/// they match the name just as well as the real thread but are not it.
/// Title/slug markers exclude most of them (`is_translation_request`,
/// `is_mod_thread_title`, `is_upcoming_thread`), and each surviving
/// candidate is then verified by fetching it: the fetch must yield a
/// discoverable version — F95Zone's tracked version, or, for threads the
/// tracker does not know, the starter-post field or title bracket — which
/// announcement and request threads do not have, and untracked candidates
/// additionally get the page-level mod/request/upcoming rejection (see
/// `fetch_thread`) even when the search title hides the type; rejected or
/// unfetchable candidates fall through to the next best match.
/// (F95Zone's own search requires a login, so discovery goes through a search
/// restricted to `site:f95zone.to/threads`; see the module docs.)
pub fn fetch_thread_link(
    search_client: &Client,
    thread_client: &Client,
    game_name: &str,
    known_version: &str,
    pace: &dyn Fn(),
) -> Result<ThreadCandidate, String> {
    let name = game_name.trim();
    if name.is_empty() {
        return Err("The game has no name to search for".into());
    }

    let search = search_url(name)?;

    let response = search_client
        .get(search)
        .send()
        .map_err(|e| format!("search request failed: {e}"))?;
    // DuckDuckGo's bot protection answers a non-browser client with HTTP
    // 403/429 (a Cloudflare-style check) rather than results. Name it as a
    // blocked search — the app resumes it in the embedded browser, where
    // the user passes the check — instead of surfacing a bare status the
    // user can only guess at.
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Err(format!(
            "{SEARCH_BLOCKED_PREFIX} (HTTP {status}) — try again later, or enter the thread URL manually"
        ));
    }
    let html = read_html_response(response)?;

    let candidates = parse_search_results(&html);
    if candidates.is_empty() && search_was_blocked(&html) {
        return Err(format!(
            "{SEARCH_BLOCKED_PREFIX} (bot check) — try again later, or enter the thread URL manually"
        ));
    }
    // Verification fetches F95Zone thread pages, so it must use the
    // thread client (host-confined redirects), never the search client
    // whose redirect policy allows any HTTPS host.
    pace();
    verify_thread_candidates(thread_client, name, known_version, &candidates, pace)
}

/// Verifies search candidates for `game_name` best-first by fetching each
/// one (see `fetch_thread_link`): the first candidate that yields a
/// discoverable version wins. Shared by the HTTP search and by the
/// embedded-browser search session (see `crate::webview`), whose candidates
/// come from the rendered results page instead of a directly fetched one —
/// the verification rules are the same either way, so they live in one
/// place.
/// Most candidates verification will fetch for one game. Every plausible
/// search match used to be fetched back-to-back (up to two requests
/// each) — a burst against F95Zone at exactly the moment it is already
/// suspicious of this client. The ranked list beyond this many is
/// vanishingly unlikely to be the thread when the top matches all fail.
const MAX_VERIFY_ATTEMPTS: usize = 5;

pub fn verify_thread_candidates(
    client: &Client,
    game_name: &str,
    known_version: &str,
    candidates: &[ThreadCandidate],
    pace: &dyn Fn(),
) -> Result<ThreadCandidate, String> {
    let name = game_name.trim();
    // Verify ranked candidates best-first by fetching them: a mod,
    // translation-request or upcoming thread can hide its type in the
    // search title (and, with bracketed trailers stripped for matching,
    // tie exactly with the real thread), but not on its own page or in the
    // version tracker — announcement/request threads yield no discoverable
    // version either way.
    // A candidate whose verification *request* fails (F95Zone rejecting or
    // rate-limiting us, a network error) is not evidence against it like
    // the semantic rejections are, so remember the first such error: if no
    // candidate verifies, surface it rather than claiming no thread
    // matches, which would send the user down the wrong path entirely.
    // Requests are paced (`pace` before each after the first, plus the
    // caller's own between-jobs pause) and capped at `MAX_VERIFY_ATTEMPTS`.
    let mut request_error: Option<String> = None;
    for (attempted, candidate) in ranked_thread_matches(name, candidates, known_version)
        .into_iter()
        .enumerate()
    {
        if attempted >= MAX_VERIFY_ATTEMPTS {
            break;
        }
        if attempted > 0 {
            pace();
        }
        match fetch_thread(client, &candidate.url) {
            Ok(info) => {
                // The fetched page's own title is the authoritative
                // identity signal (the search title may be truncated or
                // generic): when the page gave one and it does not match
                // the game name at all, this is a different game's thread
                // — not a match, version or not.
                if !info.title.is_empty()
                    && ranked_thread_matches(
                        name,
                        std::slice::from_ref(&ThreadCandidate {
                            title: info.title.clone(),
                            url: candidate.url.clone(),
                        }),
                        known_version,
                    )
                    .is_empty()
                {
                    continue;
                }
                // A version is the usual proof, but a genuine game thread
                // (semantic rejections already applied by the fetch) whose
                // poster set no discoverable version is still the game's
                // thread: suggest it and let the user confirm, instead of
                // making such threads unfindable.
                return Ok(candidate);
            }
            Err(e) if is_request_error(&e) && request_error.is_none() => {
                request_error = Some(e);
            }
            _ => {}
        }
    }
    match request_error {
        Some(e) => Err(format!(
            "Search found thread candidates, but F95Zone rejected the verification requests ({e}) — try again later, or enter the thread URL manually"
        )),
        None => Err(
            "No F95Zone thread confidently matches that name — enter the thread URL manually"
                .into(),
        ),
    }
}

/// Whether a `fetch_thread` error means the request itself failed (F95Zone
/// rejected or rate-limited it, or the network machinery gave up) as
/// opposed to the page being fetched and assessed (a mod, translation
/// request or upcoming thread, or a page with no recognisable title).
/// This matches on the prefixes `fetch_thread_page`/`read_html_response`
/// produce — they are all constructed in this module.
fn is_request_error(error: &str) -> bool {
    // A deleted/never-existent candidate (404/410) is evidence *against*
    // that candidate, not a transient failure: reporting it as a request
    // error would blame the network for a wrong link.
    if let Some(rest) = error.strip_prefix("HTTP ") {
        let code: u32 = rest
            .split_whitespace()
            .next()
            .and_then(|n| n.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok())
            .unwrap_or(0);
        if code == 404 || code == 410 {
            return false;
        }
    }
    error.starts_with("request failed:")
        || error.starts_with("HTTP ")
        || error.starts_with("could not read page:")
        || error.starts_with("version tracker check failed:")
        || error.starts_with("response too large")
        || error == "The page is not an HTML page"
}

/// Whether a search response page is DuckDuckGo's bot-check ("anomaly")
/// page rather than results: it returns HTTP 200 with no result links, so
/// without this check it is indistinguishable from a genuine no-match.
pub(crate) fn search_was_blocked(html: &str) -> bool {
    html.contains("anomaly-modal")
}

/// Extracts thread candidates from a DuckDuckGo HTML results page. Only links
/// that canonicalise to a real F95Zone thread survive; anything else (other
/// hosts, non-thread paths, page-2 variants of an already-seen thread) is
/// dropped or normalised away.
pub fn parse_search_results(html: &str) -> Vec<ThreadCandidate> {
    let doc = Html::parse_document(html);
    let Ok(selector) = Selector::parse("a.result__a") else {
        return Vec::new();
    };

    let mut seen = Vec::new();
    let mut candidates = Vec::new();
    for element in doc.select(&selector) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };
        let Some(target) = ddg_target(href) else {
            continue;
        };
        let Some(url) = canonical_thread_url(&target) else {
            continue;
        };
        if seen.contains(&url) {
            continue;
        }
        seen.push(url.clone());

        let raw: String = element.text().collect();
        let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = limit(&sanitize(&joined), MAX_TITLE_CHARS);
        let title = match title.strip_suffix(" - F95zone") {
            Some(stripped) => stripped.trim().to_string(),
            None => title,
        };
        // Translation-request, mod and upcoming threads are never game
        // candidates, however well their titles match the game name (see
        // `is_translation_request` / `is_mod_thread_title` /
        // `is_upcoming_thread`).
        if is_translation_request(&title, &url)
            || is_mod_thread_title(&title)
            || is_upcoming_thread(&title, &url)
        {
            continue;
        }
        candidates.push(ThreadCandidate { title, url });
    }
    candidates
}

/// The real address behind a search-result link: DuckDuckGo wraps results in a
/// redirect whose `uddg` query value is the (percent-encoded) target. Direct
/// links are returned as-is. The caller must still validate the result.
fn ddg_target(href: &str) -> Option<String> {
    let with_scheme = if let Some(rest) = href.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        href.to_string()
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    Some(
        parsed
            .query_pairs()
            .find(|(key, _)| key == "uddg")
            .map(|(_, value)| value.into_owned())
            .unwrap_or(with_scheme),
    )
}

/// Canonicalises an address to `https://f95zone.to/threads/<slug>/`, dropping
/// any trailing page number, query or fragment. None unless it really is an
/// F95Zone thread address.
fn canonical_thread_url(raw: &str) -> Option<String> {
    let normalized = normalize_thread_url(raw)?;
    let url = Url::parse(&normalized).ok()?;
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
    if segments.next()? != "threads" {
        return None;
    }
    Some(format!("https://f95zone.to/threads/{}/", segments.next()?))
}

/// True when a thread is a translation *request* — someone asking for a game
/// to be translated (F95Zone's "Translation Requests" forum) — rather than
/// the game's own thread. Such threads are never a game's thread: they are
/// not the game, carry no reliable version, and match the game name just as
/// well as the real thread, so they must never be picked (or fetched).
///
/// F95Zone marks them with a "[Translation Request]" title prefix —
/// sometimes after an engine prefix ("RPGM - [Translation Request] Eden"),
/// sometimes as a suffix, sometimes unbracketed — mirrored in the URL slug
/// ("translation-request-<game>.<id>", "…-translation-request.<id>").
/// Detection therefore runs on the raw title *and* the slug: on the raw
/// title because `match_title_tokens` strips bracketed segments, which
/// would strip the marker itself; on the slug in case a search-result title
/// was truncated. The word pair must be adjacent, so a game that merely
/// mentions translation ("Translation Club", a fan-translation thread) is
/// unaffected.
fn is_translation_request(title: &str, url: &str) -> bool {
    fn has_marker(text: &str) -> bool {
        let lowered = text.to_lowercase();
        let tokens: Vec<&str> = lowered
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        tokens
            .windows(2)
            .any(|pair| pair[0] == "translation" && (pair[1] == "request" || pair[1] == "requests"))
    }
    has_marker(title) || has_marker(url)
}

/// True when a search-result title carries F95Zone's "Mod" thread prefix:
/// mod threads are about a game (a fan mod for it), not the game itself, and
/// match the game name just as well — with bracketed trailers stripped for
/// matching (`match_title_tokens`), "Unholy Maiden [Seed Of Profanity]
/// [FINAL] [Dragna Studios]" ties exactly with the real thread, "Unholy
/// Maiden [v1.09] [Unit 03]". Real mod titles lead with the prefix
/// ("Mod - RPGM - Completed - …", occasionally "[Mod] …"); the separator is
/// required so a game merely starting with the word "Mod" ("Mod Squad") is
/// not mistaken for one. Search titles do not always carry the prefix,
/// which is why fetched pages are also checked (`is_mod_thread_page`).
fn is_mod_thread_title(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    title.starts_with("mod -")
        || title.starts_with("mod-")
        || title.starts_with("mod:")
        || title.starts_with("[mod]")
        // Engine-prefixed forms: "RPGM - Mod - Completed - …".
        || title.contains(" - mod - ")
        || title.contains(" - mod:")
        || title.contains(" - [mod]")
}

/// True when a fetched thread page is a mod thread: its heading carries a
/// "Mod" prefix label, or its starter post uses the mod template
/// ("Game/Creator: …" / "Modder: …" fields that game threads do not have).
/// Either signal is on the page itself, where a search-result title may
/// hide the thread type entirely.
fn is_mod_thread_page(title: &str, html: &str) -> bool {
    if is_mod_thread_title(title) {
        return true;
    }
    let doc = Html::parse_document(html);
    if let Ok(selector) = Selector::parse("h1.p-title-value .label")
        && doc
            .select(&selector)
            .any(|el| el.text().collect::<String>().trim().eq_ignore_ascii_case("mod"))
    {
        return true;
    }
    starter_post_text(&doc).is_some_and(|text| {
        static MODDER_FIELD: OnceLock<Regex> = OnceLock::new();
        static MODDER_FIELD_TABLE: OnceLock<Regex> = OnceLock::new();
        let re = MODDER_FIELD.get_or_init(|| Regex::new(r"(?im)^\s*Modder\s*:").expect("valid regex"));
        // Table-rendered fields put label and value on adjacent lines
        // ("Modder\nSomebody"), like the Version field handling.
        let table = MODDER_FIELD_TABLE
            .get_or_init(|| Regex::new(r"(?im)^[ \t]*Modder[ \t]*\n[ \t]*\S").expect("valid regex"));
        re.is_match(&text) || table.is_match(&text)
    })
}

/// True when a thread is an *upcoming* game's announcement thread rather
/// than the released game's thread. F95Zone marks these with a bracketed
/// "[Upcoming]" segment in the title ("RPGM - [Upcoming] [Unit 03] Unholy
/// Maiden" — bracket-stripped for matching, it ties exactly with the real
/// thread, and its long discussion history ranks it highly in search),
/// mirrored at the start of the slug ("upcoming-<game>.<id>"). An
/// announcement thread has no released version to check against. The marker
/// must be that bracket, a leading "Upcoming", or the slug's leading
/// segment, so a released game merely containing the word elsewhere in its
/// name ("The Upcoming …") is unaffected; the developer tag that usually
/// sits between [Upcoming] and the name is irrelevant either way.
fn is_upcoming_thread(title: &str, url: &str) -> bool {
    let title = title.trim().to_lowercase();
    let bracketed = title.contains("[upcoming]");
    let leading = title.starts_with("upcoming")
        && title["upcoming".len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
    let slug = url.split("/threads/").nth(1).unwrap_or("");
    let slug_leading =
        slug.starts_with("upcoming-") || slug.starts_with("upcoming.") || slug == "upcoming";
    bracketed || leading || slug_leading
}

/// Words that identify a game by name: lowercase alphanumeric tokens of
/// length at least two, minus platform tags (`PLATFORM_TAGS`, e.g. "-pc")
/// folder names often carry that thread titles usually omit.
/// Single-character *numeric* tokens are kept ("Game 2"): dropping them
/// made a sequel rank identically to the base game.
fn name_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| {
            (t.chars().count() >= 2 || t.chars().all(|c| c.is_ascii_digit()))
                && !t.is_empty()
                && !PLATFORM_TAGS.contains(t)
        })
        .map(|t| t.to_string())
        .collect()
}

/// Tokens of a thread title for matching, with bracketed segments removed:
/// titles carry `[v1.0] [Developer]` trailers that are not part of the game
/// name and would otherwise pollute the token set.
fn match_title_tokens(title: &str) -> Vec<String> {
    let mut cleaned = String::new();
    let mut depth: u32 = 0;
    for c in title.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => cleaned.push(c),
            _ => {}
        }
    }
    name_tokens(&cleaned)
}

/// Whether two version strings denote the same version, reusing the
/// app's version ordering (`model::is_newer`): neither is newer than
/// the other. Callers gate on both sides containing a digit, so
/// numberless strings ("Final" vs "1.0") never read as equal here;
/// trailing-zero and descriptor differences ("v1.0" vs "1.0.0",
/// "v1.0 GOLD") correctly read as equal.
fn versions_look_equal(a: &str, b: &str) -> bool {
    !crate::model::is_newer(a, b) && !crate::model::is_newer(b, a)
}

/// Ranks the candidates whose titles plausibly match the game name, best
/// first (search rank breaks ties), generously:
/// folder-derived names are often much longer than the thread title (edition,
/// platform and other suffixes), so matching is by token F1 — symmetric in
/// both directions — with an additional subset rule (a short thread title
/// fully contained in a long folder name is a strong match even at low
/// recall). A title that is a prefix of the name (or vice versa) gets a small
/// bonus; search rank breaks ties. Empty when nothing is even plausibly
/// the game.
///
/// Two signals refine the token score, both aimed at "wrong sibling
/// thread" mistakes (the reported case: installed "SpunkStock v1.0"
/// ranked below "SpunkStock 2 [v0.1]" purely because the sequel's
/// shorter title scored higher precision than the original's
/// "SpunkStock: Music Festival [v1.0]"):
///
/// * An unmatched *numeric* title token ("SpunkStock **2**") is a
///   sequel/episode marker, far more discriminating than an unmatched
///   subtitle word, so it costs the candidate a flat penalty instead of
///   the mild precision dip every extra word pays. (A wanted number —
///   the folder really is the sequel — is matched, not penalised.)
/// * `known_version` (the installed version as typed/guessed by the
///   user, `""` when unknown) is compared with the candidate's
///   bracketed title version: an exact match is a strong bonus, a
///   bracket version *older* than the installed one a small penalty
///   (threads only move forward, so an older-bracket thread is likely
///   a different release line), and a *newer* bracket version is
///   neutral (the installed copy predating the thread's latest release
///   is the normal case). No bracket version in the title: neutral.
///
/// Generosity trades precision for recall, so callers must not store the
/// result unchecked: `fetch_thread_link` verifies each candidate by
/// fetching its page (rejecting mod/request threads whose search titles
/// hide their type), and its result is a *suggestion* the user confirms
/// before it becomes the game's thread link.
fn ranked_thread_matches(
    game_name: &str,
    candidates: &[ThreadCandidate],
    known_version: &str,
) -> Vec<ThreadCandidate> {
    let unique = |tokens: Vec<String>| -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for token in tokens {
            if !seen.contains(&token) {
                seen.push(token);
            }
        }
        seen
    };
    let want = unique(name_tokens(game_name));
    if want.is_empty() {
        return Vec::new();
    }

    let mut scored: Vec<(f32, &ThreadCandidate)> = Vec::new();
    for candidate in candidates {
        // Never rank a translation-request, mod or upcoming thread, even
        // if it is the only plausible match. `parse_search_results`
        // already drops them; this keeps the guarantee for candidates from
        // any other caller. (A mod thread whose search title lacks the
        // "Mod" prefix can still slip through here — `fetch_thread_link`'s
        // verification fetch is what catches those.)
        if is_translation_request(&candidate.title, &candidate.url)
            || is_mod_thread_title(&candidate.title)
            || is_upcoming_thread(&candidate.title, &candidate.url)
        {
            continue;
        }
        let have = unique(match_title_tokens(&candidate.title));
        if have.is_empty() {
            continue;
        }
        let matched = want.iter().filter(|t| have.contains(t)).count();
        let recall = matched as f32 / want.len() as f32;
        let precision = matched as f32 / have.len() as f32;
        let f1 = if recall + precision > 0.0 {
            2.0 * recall * precision / (recall + precision)
        } else {
            0.0
        };
        let subset = matched >= 2 && precision >= 0.8;
        if f1 < 0.5 && recall < 0.75 && !subset {
            continue;
        }
        let prefix_bonus = (have.len() >= want.len() && have[..want.len()] == want[..])
            || (want.len() > have.len() && want[..have.len()] == have[..]);
        // Rank mainly by recall (thread titles carry forum-category prefixes
        // that would unfairly tank precision/F1 for the *right* thread, e.g.
        // "VN - Ren'Py - Completed - A Night With: Spirit"), with precision as
        // a tiebreaker and a small bonus for a title that is a prefix of the
        // folder name or vice versa.
        let mut score = recall + 0.5 * precision + if prefix_bonus { 0.1 } else { 0.0 };
        // Unmatched numeric token(s) in the title: a sequel marker the
        // folder name does not ask for (see the doc comment). Flat, not
        // per-token, so a long numbered subtitle cannot sink a thread
        // below the plausibility gate's neighbours entirely.
        if have
            .iter()
            .any(|t| t.chars().all(|c| c.is_ascii_digit()) && !want.contains(t))
        {
            score -= 0.3;
        }
        // Title-bracket version vs the installed version (see doc).
        let known_version = known_version.trim();
        if !known_version.is_empty()
            && let Some(bracket) = version_from_title(&candidate.title)
            && bracket.chars().any(|c| c.is_ascii_digit())
            && known_version.chars().any(|c| c.is_ascii_digit())
        {
            if versions_look_equal(&bracket, known_version) {
                score += 0.35;
            } else if crate::model::is_newer(known_version, &bracket) {
                score -= 0.15;
            }
        }
        scored.push((score, candidate));
    }
    // Stable, so equal scores keep search-result order (the old tie-break).
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().map(|(_, candidate)| candidate.clone()).collect()
}


pub fn parse_thread_page(html: &str) -> Result<ThreadInfo, String> {
    // Reject soft-200 interstitials up front: a Cloudflare challenge or a
    // login wall parses "successfully" as generic page text and must
    // never mint a version. (The embedded-browser path applies its own
    // ready/blocked probes; HTTP must be at least as strict.)
    let lowered = html.to_lowercase();
    if lowered.contains("just a moment")
        || lowered.contains("challenges.cloudflare.com")
        || lowered.contains("cf-chl-widget")
        || lowered.contains("/cdn-cgi/challenge-platform/")
    {
        return Err(
            "Cloudflare challenged the thread page (it requires a browser session)".into(),
        );
    }
    let doc = Html::parse_document(html);

    // XenForo (which F95Zone uses) puts the thread title in h1.p-title-value.
    // The document <title> is *not* accepted as a fallback: login and
    // generic forum pages have one too, and a thread page always carries
    // the h1.
    let title = first_text(&doc, "h1.p-title-value")
        .ok_or_else(|| "could not find a thread title (the page layout may have changed)".to_string())?;
    let title = limit(&sanitize(&title), MAX_TITLE_CHARS);
    let title_lower = title.to_lowercase();
    if title_lower == "log in" || title_lower.starts_with("log in |") || title_lower.starts_with("sign up") {
        return Err("That address led to the login page, not a thread".into());
    }

    // The starter post's own "Version:" field is set by the poster as part of
    // the thread's structured info and is more reliable than the title
    // bracket, which posters often forget to update. The title is only the
    // last-resort fallback (see `fetch_thread` for the website-set version
    // that outranks both).
    let version = version_from_post(&doc)
        .or_else(|| version_from_title(&title))
        .map(|v| limit(&sanitize(&v), MAX_VERSION_CHARS));
    Ok(ThreadInfo { title, version })
}

/// The starter post's text with line breaks preserved (`<br>` and block
/// elements become newlines), so labelled fields like `Version: 1.2` stay on
/// their own lines instead of running into the next field.
fn starter_post_text(doc: &Html) -> Option<String> {
    // Most specific first: a combined selector list would return the first
    // match in document order, which can be a lesser element (e.g. an
    // `article.message-body` outside the starter post) when the specific
    // ones are absent — and if the starter-post classes change, the
    // fallbacks still find the post body.
    for selector_str in [
        ".message-threadStarterPost .bbWrapper",
        ".message-threadStarterPost article",
        ".message-threadStarterPost",
        "article.message-body .bbWrapper",
        "article.message-body",
    ] {
        let Ok(selector) = Selector::parse(selector_str) else {
            continue;
        };
        let Some(element) = doc.select(&selector).next() else {
            continue;
        };
        let mut out = String::new();
        collect_text_lines(element, &mut out);
        if !out.trim().is_empty() {
            return Some(out);
        }
    }
    None
}

fn collect_text_lines(element: scraper::ElementRef<'_>, out: &mut String) {
    // Document-order walk: text as-is, a newline at each <br> and at each block
    // element (start tags suffice to put labelled fields on their own lines).
    for node in element.descendants() {
        match node.value() {
            scraper::Node::Text(text) => out.push_str(&text.text),
            scraper::Node::Element(el)
                // Block starts and table/definition cells start a new line,
                // so a labelled field rendered as a table row
                // (`<td>Version</td><td>1.2</td>`) lands label and value on
                // their own lines instead of running together as
                // "Version1.2".
                if (el.name() == "br"
                    || matches!(
                        el.name(),
                        "div" | "p" | "li" | "tr" | "td" | "th" | "dt" | "dd"
                    ))
                => {
                    out.push('\n');
                }
            _ => {}
        }
    }
}

/// The starter post's `Version:` field value, if it has one. Handles the
/// label and value on one line (`Version: 1.2`) and on adjacent lines (a
/// table row or definition list puts each in its own cell:
/// `Version` / `1.2`) — the latter is how F95Zone's structured thread info
/// renders, and missing it silently fell back to the title bracket.
fn version_from_post(doc: &Html) -> Option<String> {
    static VERSION_FIELD: OnceLock<Regex> = OnceLock::new();
    static VERSION_FIELD_NEXT_LINE: OnceLock<Regex> = OnceLock::new();
    let same_line = VERSION_FIELD.get_or_init(|| {
        Regex::new(r"(?im)^\s*(?:Game\s+)?Version\s*:\s*(.+)$").expect("valid regex")
    });
    let next_line = VERSION_FIELD_NEXT_LINE.get_or_init(|| {
        Regex::new(r"(?im)^[ \t]*(?:Game[ \t]+)?Version[ \t]*:?[ \t]*\n[ \t]*([^\n]+?)[ \t]*$")
            .expect("valid regex")
    });
    let text = starter_post_text(doc)?;
    let captured = same_line
        .captures(&text)
        .or_else(|| next_line.captures(&text))?
        .get(1)?
        .as_str()
        .trim();
    (!captured.is_empty()).then(|| captured.to_string())
}

fn limit(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn first_text(doc: &Html, css: &str) -> Option<String> {
    let selector = Selector::parse(css).ok()?;
    let element = doc.select(&selector).next()?;
    let raw: String = element.text().collect();
    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// Thread titles usually carry the version in brackets, e.g. "[v0.6]" or "[0.6.1]".
/// Falls back to a loose "v1.2.3" anywhere in the title.
fn version_from_title(title: &str) -> Option<String> {
    static BRACKETED: OnceLock<Regex> = OnceLock::new();
    static LOOSE: OnceLock<Regex> = OnceLock::new();

    let bracketed = BRACKETED.get_or_init(|| {
        Regex::new(r"\[\s*(v\d[^]]*|\d+\.\d+[^]]*)]").unwrap()
    });
    let loose = LOOSE.get_or_init(|| Regex::new(r"(?i)\bv(\d+(?:\.\d+)+)").unwrap());

    if let Some(caps) = bracketed.captures(title) {
        return Some(caps[1].trim().to_string());
    }
    loose.captures(title).map(|caps| caps[1].to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        ThreadCandidate,
        ThreadInfo,
        blocked_page_error,
        build_client,
        fetch_thread,
        fetch_threads,
        is_duckduckgo_https_url,
        is_f95_https_url,
        is_page_blocked_error,
        is_search_blocked_error,
        normalize_thread_url,
        search_url,
        thread_info_from_html,
        thread_id_from_url,
        parse_sam_versions,
        is_request_error,
        search_was_blocked,
        parse_search_results,
        is_translation_request,
        is_mod_thread_title,
        is_mod_thread_page,
        is_upcoming_thread,
        ranked_thread_matches,
        parse_thread_page,
        Url,
    };

    #[test]
    fn duckduckgo_search_hosts_and_blocked_errors_are_recognised() {
        // The browser search session may only ever sit on DuckDuckGo's own
        // HTTPS search pages (no credentials, no unusual ports).
        assert!(is_duckduckgo_https_url("https://html.duckduckgo.com/html/?q=x"));
        assert!(is_duckduckgo_https_url("https://duckduckgo.com/?q=x"));
        assert!(!is_duckduckgo_https_url("http://html.duckduckgo.com/html/?q=x"));
        assert!(!is_duckduckgo_https_url("https://evilduckduckgo.com/html/?q=x"));
        assert!(!is_duckduckgo_https_url("https://html.duckduckgo.com.evil.example/html/"));
        assert!(!is_duckduckgo_https_url("https://user@html.duckduckgo.com/html/"));
        assert!(!is_duckduckgo_https_url("https://html.duckduckgo.com:8443/html/"));

        // The shared search address is the site-restricted query both the
        // HTTP search and the browser session use.
        let url = search_url("Some Game").expect("search address builds");
        assert_eq!(url.host_str(), Some("html.duckduckgo.com"));
        assert_eq!(url.path(), "/html/");
        let query = url.query().unwrap_or_default();
        assert!(query.contains("site%3Af95zone.to%2Fthreads"), "{query}");
        assert!(query.contains("Some+Game"), "{query}");

        // Only the blocked-search errors (HTTP 403/429 and the bot-check
        // page) carry the prefix the app resumes in the browser solve; a
        // genuine no-match must not.
        assert!(is_search_blocked_error(
            "DuckDuckGo blocked the search (HTTP 403 Forbidden) — try again later..."
        ));
        assert!(is_search_blocked_error(
            "DuckDuckGo blocked the search (bot check) — try again later..."
        ));
        // Cloudflare-challenged thread-page scrapes (bare or enriched) are
        // the thread-side equivalent; other failures are not.
        assert!(is_page_blocked_error("HTTP 403 Forbidden"));
        assert!(is_page_blocked_error(
            "HTTP 403 Forbidden — Cloudflare challenged the thread page..."
        ));
        assert!(!is_page_blocked_error("HTTP 500 Internal Server Error"));
        assert!(!is_page_blocked_error("That thread is a mod, not a game thread"));
        assert!(!is_search_blocked_error(
            "No F95Zone thread confidently matches that name — enter the thread URL manually"
        ));
        assert!(!is_search_blocked_error(
            "Search found thread candidates, but F95Zone rejected..."
        ));
    }

    /// The top-ranked match, for tests that only care about the winner.
    fn pick_thread_match(
        game_name: &str,
        candidates: &[ThreadCandidate],
    ) -> Option<ThreadCandidate> {
        ranked_thread_matches(game_name, candidates, "").into_iter().next()
    }

    /// The top-ranked match for a name plus a known installed version.
    fn pick_thread_match_v(
        game_name: &str,
        known_version: &str,
        candidates: &[ThreadCandidate],
    ) -> Option<ThreadCandidate> {
        ranked_thread_matches(game_name, candidates, known_version)
            .into_iter()
            .next()
    }

    #[test]
    fn accepts_f95_thread_addresses() {
        assert!(normalize_thread_url("https://f95zone.to/threads/game.123/").is_some());
        assert!(normalize_thread_url("f95zone.to/threads/game.123/").is_some());
        assert!(normalize_thread_url("http://www.f95zone.to/threads/game.123/").is_some());
    }

    #[test]
    fn search_results_parse_validate_and_match() {
        // Shaped like the real search page: redirect-wrapped links, a page-2
        // duplicate of the second thread, a hostile off-site result, and a
        // translation-request thread for the same game ranked first.
        let html = r#"
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ff95zone.to%2Fthreads%2Ftranslation-request-a-night-with-yoruichi.111%2F&amp;rut=w">[Translation Request] A Night With: Yoruichi [v1.0] [Naughty Narratives] - F95zone</a>
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ff95zone.to%2Fthreads%2Fa-night-with-yoruichi-seed-mod.555%2F&amp;rut=v">Mod - RPGM - Completed - A Night With: Yoruichi [Seed Mod] [FINAL] [Someone] - F95zone</a>
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ff95zone.to%2Fthreads%2Fupcoming-a-night-with-yoruichi-naughty-narratives.444%2F&amp;rut=u">RPGM - [Upcoming] [Naughty Narratives] A Night With: Yoruichi - F95zone</a>
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ff95zone.to%2Fthreads%2Fa-night-with-yoruichi-v1-0-naughty-narratives.247448%2F&amp;rut=x">A Night With: Yoruichi [v1.0] [Naughty Narratives] - F95zone</a>
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ff95zone.to%2Fthreads%2Fa-night-with-spirit-final-naughty-narratives.223806%2Fpage-2&amp;rut=y">VN - Ren'Py - Completed - A Night With: Spirit [Final] [Naughty Narratives]</a>
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fevil.example%2Fthreads%2Fa-night-with-yoruichi.1%2F&amp;rut=z">A Night With: Yoruichi fake</a>
        "#;

        let candidates = parse_search_results(html);
        // The off-site result is rejected by canonical validation, and the
        // translation-request, mod and upcoming results are dropped as
        // candidates outright.
        assert_eq!(candidates.len(), 2);
        // Page-2 suffix is canonicalised away.
        assert_eq!(
            candidates[1].url,
            "https://f95zone.to/threads/a-night-with-spirit-final-naughty-narratives.223806/"
        );
        // The site-name suffix is stripped from titles.
        assert_eq!(
            candidates[0].title,
            "A Night With: Yoruichi [v1.0] [Naughty Narratives]"
        );

        // The right sibling game wins over the also-plausible sequel.
        let picked = pick_thread_match("A Night With: Yoruichi", &candidates)
            .expect("yoruichi thread should match");
        assert!(picked.url.contains("yoruichi"), "{}", picked.url);
        let spirit = pick_thread_match("A Night With: Spirit", &candidates)
            .expect("spirit thread should match");
        assert!(spirit.url.contains("spirit"), "{}", spirit.url);

        // A folder-derived name much longer than the thread title still
        // matches its (fully contained) thread title — recall alone would
        // reject this (3 of 7 tokens), F1/subset scoring accepts it.
        let long = pick_thread_match(
            "A Night With: Yoruichi - Directors Cut Extended Edition",
            &candidates,
        )
        .expect("long folder name should still match its thread");
        assert!(long.url.contains("yoruichi"), "{}", long.url);

        // No plausible match -> None, rather than a guess.
        assert!(pick_thread_match("Completely Different Game", &candidates).is_none());
        assert!(pick_thread_match("", &candidates).is_none());
        // A "-pc" folder suffix does not block matching.
        assert!(pick_thread_match("A Night With: Yoruichi-pc", &candidates).is_some());
    }

    #[test]
    fn sequel_and_version_signals_rank_the_original_first() {
        // The reported case: folder "SpunkStock v1.0 PC" parses to name
        // "SpunkStock" + installed "v1.0". The original's long subtitle
        // ("Music Festival") tanks its precision next to the sequel's
        // short "SpunkStock 2" title, so token scoring alone picked the
        // sequel (listed first here, as search had it first visible).
        let candidate = |title: &str, slug: &str| ThreadCandidate {
            title: title.to_string(),
            url: format!("https://f95zone.to/threads/{slug}/"),
        };
        let original = candidate(
            "SpunkStock: Music Festival [v1.0] [Regulus]",
            "spunkstock-music-festival-v1-0-regulus.100",
        );
        let sequel = candidate(
            "SpunkStock 2 [v0.1] [Regulus]",
            "spunkstock-2-v0-1-regulus.200",
        );
        let both = [sequel.clone(), original.clone()];

        // No version known: the sequel's unmatched "2" still loses.
        let picked = pick_thread_match("SpunkStock", &both).expect("a thread should match");
        assert_eq!(picked.url, original.url);

        // Installed v1.0 known: the original's bracket matches it
        // exactly and the sequel's older bracket counts against it.
        let picked = pick_thread_match_v("SpunkStock", "v1.0", &both)
            .expect("a thread should match");
        assert_eq!(picked.url, original.url);

        // The sequel itself, correctly identified when asked for.
        let picked = pick_thread_match_v("SpunkStock 2", "v0.1", &both)
            .expect("the sequel should match");
        assert_eq!(picked.url, sequel.url);

        // Equal titles: the bracket matching the installed version wins
        // over search order, and a *newer* bracket (thread moved on
        // since the installed copy) still ranks (no penalty).
        let current = candidate("Some Game [v1.2] [Dev]", "some-game-v1-2.300");
        let stale = candidate("Some Game [v0.9] [Dev]", "some-game-v0-9.301");
        let picked = pick_thread_match_v("Some Game", "1.2", &[stale.clone(), current.clone()])
            .expect("a thread should match");
        assert_eq!(picked.url, current.url);
        let newer = candidate("Some Game [v1.5] [Dev]", "some-game-v1-5.302");
        let picked = pick_thread_match_v("Some Game", "v1.2", &[newer.clone(), stale.clone()])
            .expect("a thread should match");
        // Exact match is gone here; newer bracket must not be penalised
        // below the older-bracket thread.
        assert_eq!(picked.url, newer.url);
    }

    #[test]
    fn translation_request_threads_are_never_picked() {
        let candidate = |title: &str, slug: &str| ThreadCandidate {
            title: title.to_string(),
            url: format!("https://f95zone.to/threads/{slug}/"),
        };

        // The marker's real-world shapes: bracketed prefix, engine-prefixed,
        // bracketed suffix, unbracketed, and slug-only (title truncated).
        let requests = vec![
            candidate("[Translation Request] Ruins Seeker", "translation-request-ruins-seeker.35086"),
            candidate("RPGM - [Translation Request] Ruins Seeker", "translation-request-ruins-seeker.35086"),
            candidate(
                "Ruins Seeker [kamichichi] [Full Game] [Translation Request]",
                "ruins-seeker-kamichichi-full-game-translation-request.286685",
            ),
            candidate("Translation Request Ruins Seeker", "translation-request-ruins-seeker.7"),
            candidate("Ruins Seeker", "translation-request-ruins-seeker.4"),
        ];
        for request in &requests {
            assert!(
                is_translation_request(&request.title, &request.url),
                "not detected: {} {}",
                request.title,
                request.url
            );
        }

        // With only request threads on offer there is no match at all...
        assert!(pick_thread_match("Ruins Seeker", &requests).is_none());
        // ...and ranked ahead of the real thread, a request still loses.
        let game = candidate("Ruins Seeker [v1.0] [Dev]", "ruins-seeker.999");
        let mut mixed = requests.clone();
        mixed.push(game.clone());
        let picked = pick_thread_match("Ruins Seeker", &mixed).expect("the game thread should win");
        assert_eq!(picked.url, game.url);

        // The marker must be adjacent: merely mentioning translation is fine.
        assert!(!is_translation_request("Translation Club [v0.2] [Dev]", "https://f95zone.to/threads/translation-club.5/"));
        assert!(!is_translation_request(
            "Ruins Seeker [v1.0] [English Translation]",
            "https://f95zone.to/threads/ruins-seeker.9/"
        ));
        let club = candidate("Translation Club [v0.2] [Dev]", "translation-club.5");
        assert!(pick_thread_match("Translation Club", std::slice::from_ref(&club)).is_some());

        // Case, quotes and the plural form are still the marker.
        assert!(is_translation_request("[Translation REquest] Kei", ""));
        assert!(is_translation_request("Subterranean \"Translation request\"", ""));
        assert!(is_translation_request("Translation Requests - WHY?", ""));
    }

    #[test]
    fn mod_threads_are_never_picked() {
        // The reported case: the "Seed Of Profanity" mod thread for Unholy
        // Maiden was suggested instead of the game thread. The mod's search
        // title may or may not carry its "Mod -" prefix.
        let candidate = |title: &str, slug: &str| ThreadCandidate {
            title: title.to_string(),
            url: format!("https://f95zone.to/threads/{slug}/"),
        };
        let game = candidate(
            "RPGM - Completed - Unholy Maiden [v1.09] [Unit 03]",
            "unholy-maiden-v1-09-unit-03.280971",
        );
        let prefixed_mod = candidate(
            "Mod - RPGM - Completed - Unholy Maiden [Seed Of Profanity] [FINAL] [Dragna Studios]",
            "unholy-maiden-seed-of-profanity-final-dragna-studios.289183",
        );
        let bare_mod = candidate(
            "Unholy Maiden [Seed Of Profanity] [FINAL] [Dragna Studios]",
            "unholy-maiden-seed-of-profanity-final-dragna-studios.289183",
        );

        // Prefixed mod titles are excluded outright...
        assert!(is_mod_thread_title(&prefixed_mod.title));
        assert!(pick_thread_match("Unholy Maiden", std::slice::from_ref(&prefixed_mod)).is_none());
        let picked = pick_thread_match("Unholy Maiden", &[prefixed_mod.clone(), game.clone()])
            .expect("the game thread should win");
        assert_eq!(picked.url, game.url);

        // ...but a prefix-less search title hides the type (after bracket
        // stripping it even outranks the prefixed real thread), which is
        // why `fetch_thread_link` verifies by fetching the page and falls
        // through to the next ranked candidate.
        assert!(!is_mod_thread_title(&bare_mod.title));
        let ranked =
            ranked_thread_matches("Unholy Maiden", &[bare_mod.clone(), game.clone()], "");
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].url, bare_mod.url);
        assert_eq!(ranked[1].url, game.url);

        // On the fetched page itself the type cannot hide: the mod template
        // carries a "Modder:" field (game threads carry "Developer:").
        let mod_html = r#"
            <html><body>
            <h1 class="p-title-value">Unholy Maiden [Seed Of Profanity] [FINAL] [Dragna Studios]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <b>Game/Creator:</b> Unit 03<br>
            <b>Modder:</b> Dragna Studios<br>
            <b>Mod Version:</b> FINAL [2.4]<br>
            </div></article>
            </body></html>
        "#;
        assert!(is_mod_thread_page(&bare_mod.title, mod_html));

        // A "Mod" prefix label in the heading is likewise a mod thread.
        let labelled_html = r#"
            <html><body>
            <h1 class="p-title-value"><span class="label label--green">Mod</span> Unholy Maiden [Seed Of Profanity]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">A mod.</div></article>
            </body></html>
        "#;
        assert!(is_mod_thread_page(&bare_mod.title, labelled_html));

        // A game thread page is neither: no label, "Developer:" not "Modder:".
        let game_html = r#"
            <html><body>
            <h1 class="p-title-value">Unholy Maiden [v1.09] [Unit 03]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <b>Developer:</b> Unit 03<br>
            <b>Version</b>: 1.09<br>
            </div></article>
            </body></html>
        "#;
        assert!(!is_mod_thread_page(&game.title, game_html));

        // The separator matters: a game merely starting with "Mod" is safe.
        assert!(!is_mod_thread_title("Mod Squad [v0.1] [Dev]"));
        assert!(!is_mod_thread_title(&game.title));
    }

    #[test]
    fn upcoming_threads_are_never_picked() {
        // The reported case: the Feb-2024 "[Upcoming]" announcement thread
        // for Unholy Maiden was suggested instead of the released game's
        // thread (Dec 2025). Bracket-stripped, both titles are just
        // "Unholy Maiden"; the announcement's long discussion ranks it
        // highly in search.
        let candidate = |title: &str, slug: &str| ThreadCandidate {
            title: title.to_string(),
            url: format!("https://f95zone.to/threads/{slug}/"),
        };
        let game = candidate(
            "RPGM - Completed - Unholy Maiden [v1.09] [Unit 03]",
            "unholy-maiden-v1-09-unit-03.280971",
        );
        let upcoming = candidate(
            "RPGM - [Upcoming] [Unit 03] Unholy Maiden",
            "upcoming-unit-03-unholy-maiden.191572",
        );

        // The marker in its real shapes: bracketed in the search title,
        // bracketed in the fetched heading, leading unbracketed, slug-only.
        assert!(is_upcoming_thread(&upcoming.title, &upcoming.url));
        assert!(is_upcoming_thread("[Upcoming] [Unit 03] Unholy Maiden", &upcoming.url));
        assert!(is_upcoming_thread("Upcoming Unholy Maiden", "https://f95zone.to/threads/unholy-maiden.1/"));
        assert!(is_upcoming_thread("Unholy Maiden", &upcoming.url));

        // Never picked, ahead of the real thread or alone...
        assert!(pick_thread_match("Unholy Maiden", std::slice::from_ref(&upcoming)).is_none());
        let picked = pick_thread_match("Unholy Maiden", &[upcoming.clone(), game.clone()])
            .expect("the released game thread should win");
        assert_eq!(picked.url, game.url);

        // ...and never fetched as a game thread either (its heading keeps
        // the [Upcoming] bracket, and the slug keeps the marker).
        let fetched_title = "[Upcoming] [Unit 03] Unholy Maiden";
        assert!(is_upcoming_thread(fetched_title, &upcoming.url));

        // The word elsewhere in a released game's name is not the marker.
        assert!(!is_upcoming_thread(&game.title, &game.url));
        assert!(!is_upcoming_thread(
            "The Upcoming [v1.0] [Dev]",
            "https://f95zone.to/threads/the-upcoming.7/"
        ));
    }

    #[test]
    fn sam_version_comes_from_the_website_checker() {
        // Shape verified against the live endpoint. One id's version is its
        // entry in the bulk map.
        let version = |body: &str, id: u64| parse_sam_versions(body).ok()?.remove(&id);
        let body = r#"{"status":"ok","msg":{"1697":"v1.49.2","247448":"v1.0"}}"#;
        assert_eq!(version(body, 1697).as_deref(), Some("v1.49.2"));
        assert_eq!(version(body, 247448).as_deref(), Some("v1.0"));
        // Untracked id and the "Unknown" sentinel mean "no website-set
        // version" — a definitive miss the caller may fall back from.
        assert_eq!(version(body, 999), None);
        assert_eq!(
            version(r#"{"status":"ok","msg":{"5":"Unknown"}}"#, 5),
            None
        );
        // Error status and garbage are *errors*, not misses: falling back
        // on them would scrape Cloudflare for every offline check.
        assert!(parse_sam_versions(r#"{"status":"error","msg":"nope"}"#).is_err());
        assert!(parse_sam_versions("not json").is_err());
        assert_eq!(version(r#"{"status":"ok","msg":{"5":""}}"#, 5), None);
    }

    #[test]
    fn sam_versions_come_from_a_bulk_checker_response() {
        // Shape verified against the live endpoint. Only clean, usable
        // entries survive: the "Unknown" sentinel, empty and non-string
        // versions, and unparseable ids are dropped, as are untracked ids
        // (absent from the response altogether).
        let body = r#"{"status":"ok","msg":{"1697":"v1.49.2","247448":"v1.0","5":"Unknown","6":"","7":123,"x":"v9"}}"#;
        let versions = parse_sam_versions(body).unwrap();
        assert_eq!(versions.get(&1697).map(String::as_str), Some("v1.49.2"));
        assert_eq!(versions.get(&247448).map(String::as_str), Some("v1.0"));
        assert_eq!(versions.len(), 2);
        // Error status and garbage are errors, not empty (definitive-miss) results.
        assert!(parse_sam_versions(r#"{"status":"error","msg":"Thread not found"}"#).is_err());
        assert!(parse_sam_versions("not json").is_err());
    }

    #[test]
    fn fetched_html_yields_thread_info_and_rejects_non_game_threads() {
        // The verification-browser path feeds rendered HTML through the same
        // door as the HTTP fetch: a game page parses, a mod page is refused.
        let game_html = r#"
            <html><body>
            <h1 class="p-title-value">Some Game [v9.9] [Dev]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <b>Developer:</b> Dev<br><b>Version</b>: 1.2.3<br>
            </div></article>
            </body></html>
        "#;
        let info = thread_info_from_html(
            game_html,
            "https://f95zone.to/threads/some-game.42/",
        )
        .expect("a game page should parse");
        assert_eq!(info.version.as_deref(), Some("1.2.3"));
        assert!(info.title.contains("Some Game"));

        let mod_html = r#"
            <html><body>
            <h1 class="p-title-value">Some Game [Seed Mod] [FINAL] [Someone]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <b>Game/Creator:</b> Dev<br><b>Modder:</b> Someone<br>
            </div></article>
            </body></html>
        "#;
        assert_eq!(
            thread_info_from_html(mod_html, "https://f95zone.to/threads/some-game-mod.43/")
                .unwrap_err(),
            "That thread is a mod, not a game thread"
        );
    }

    #[test]
    fn f95_https_allowlist_accepts_only_plain_f95_addresses() {
        // The verification browser may only navigate within F95Zone over
        // HTTPS (challenge subresources are not top-level navigations).
        assert!(is_f95_https_url("https://f95zone.to/threads/game.1/"));
        assert!(is_f95_https_url("https://www.f95zone.to/threads/game.1/?x=1"));
        assert!(!is_f95_https_url("http://f95zone.to/threads/game.1/"));
        assert!(!is_f95_https_url("https://f95zone.to.evil.example/threads/game.1/"));
        assert!(!is_f95_https_url("https://user:pass@f95zone.to/threads/game.1/"));
        assert!(!is_f95_https_url("https://f95zone.to:8443/threads/game.1/"));
        assert!(!is_f95_https_url("not a url"));
    }

    #[test]
    fn blocked_page_error_explains_a_challenged_thread_page() {
        // Tracker yielded nothing and the page is challenged: say both, so a
        // bare 403 is not mistaken for a ban or a bad link. The `HTTP …`
        // prefix survives (see `is_request_error`).
        let explained = blocked_page_error("HTTP 403 Forbidden".to_string(), true);
        assert!(explained.starts_with("HTTP 403 Forbidden"), "{explained}");
        assert!(explained.contains("Cloudflare"), "{explained}");
        assert!(explained.contains("tracker"), "{explained}");
        assert!(is_request_error(&explained));

        // Without a tracker lookup, or for any other failure, the original
        // error stands unchanged.
        assert_eq!(
            blocked_page_error("HTTP 403 Forbidden".to_string(), false),
            "HTTP 403 Forbidden"
        );
        assert_eq!(
            blocked_page_error("HTTP 404 Not Found".to_string(), true),
            "HTTP 404 Not Found"
        );
    }

    /// Regression test for the "every update check is HTTP 403" failure:
    /// thread pages sit behind a Cloudflare managed challenge that no
    /// non-browser client passes, so a tracked thread must answer from the
    /// checker endpoint alone. Live-network; run explicitly with
    /// `cargo test -- --ignored`.
    #[test]
    #[ignore = "live F95Zone network test"]
    fn live_tracked_thread_answers_from_the_checker_despite_the_page_challenge() {
        let client = build_client().expect("client should build");
        let info = fetch_thread(
            &client,
            "https://f95zone.to/threads/a-night-with-yoruichi-v1-0-naughty-narratives.247448/",
        )
        .expect("a tracked thread should yield its version without the thread page");
        assert!(
            info.version.as_deref().is_some_and(|v| !v.is_empty()),
            "expected a tracked version, got {info:?}"
        );
        // Checker-only: no page was fetched for a title.
        assert!(info.title.is_empty(), "unexpected title: {:?}", info.title);
    }

    /// The batch counterpart: several games (two of them sharing one
    /// thread, one pointing at a mod thread the tracker does not know) are
    /// checked in a single checker request, every game reports once,
    /// tracked games answer from the tracker, and the mod thread fails —
    /// via the page fallback, whose Cloudflare challenge (or, when the
    /// page does load, the mod rejection) is the expected failure here.
    /// Live-network; run explicitly with `cargo test -- --ignored`.
    #[test]
    #[ignore = "live F95Zone network test"]
    fn live_batch_answers_tracked_games_from_one_checker_request() {
        let client = build_client().expect("client should build");
        let yoruichi =
            "https://f95zone.to/threads/a-night-with-yoruichi-v1-0-naughty-narratives.247448/"
                .to_string();
        let threads = vec![
            (1, yoruichi.clone()),
            (2, "https://f95zone.to/threads/some-game-v1-0-dev.1697/".to_string()),
            (3, yoruichi),
            (
                4,
                "https://f95zone.to/threads/unholy-maiden-seed-of-profanity-final-dragna-studios.289183/"
                    .to_string(),
            ),
        ];
        let mut results: Vec<(u64, Result<ThreadInfo, String>)> = Vec::new();
        let finished = fetch_threads(
            &client,
            &threads,
            &|| {},
            &mut |id, result| {
                results.push((id, result));
                true
            },
        );
        assert!(finished);
        assert_eq!(results.len(), threads.len(), "{results:?}");

        for game_id in [1, 2, 3] {
            let (_, result) = results
                .iter()
                .find(|(id, _)| *id == game_id)
                .expect("every game reports");
            let info = result
                .as_ref()
                .unwrap_or_else(|e| panic!("game {game_id} should be tracked: {e}"));
            assert!(
                info.version.as_deref().is_some_and(|v| !v.is_empty()),
                "game {game_id} should carry a tracked version: {info:?}"
            );
            assert!(info.title.is_empty(), "game {game_id} should be checker-only");
        }
        // Games 1 and 3 share a thread, so they share its tracked version.
        let version = |game_id: u64| {
            results
                .iter()
                .find(|(id, _)| *id == game_id)
                .and_then(|(_, r)| r.as_ref().ok())
                .and_then(|info| info.version.clone())
        };
        assert_eq!(version(1), version(3));

        let (_, mod_result) = results.iter().find(|(id, _)| *id == 4).expect("mod game reports");
        assert!(
            mod_result.is_err(),
            "a mod thread must not yield a game version: {mod_result:?}"
        );
    }

    #[test]
    fn thread_id_comes_from_the_url_slug() {
        let cases = [
            ("https://f95zone.to/threads/some-game-v1-0-dev.247448/", Some(247448)),
            ("https://www.f95zone.to/threads/some-game.1697/page-2", Some(1697)),
            ("https://f95zone.to/threads/no-id-here/", None),
            // Only the segment directly under /threads/ counts: an id in
            // any other segment must never be attributed to this thread.
            ("https://f95zone.to/forums/games.2/", None),
            ("https://f95zone.to/threads/foo.999/1697", Some(999)),
            ("https://f95zone.to/threads/no-id/1697", None),
        ];
        for (raw, expected) in cases {
            let url = Url::parse(raw).unwrap();
            assert_eq!(thread_id_from_url(&url), expected, "{raw}");
        }
    }

    #[test]
    fn post_version_field_beats_the_title_bracket() {
        // Title says v9.9 (stale); the starter post's Version field says 1.2.3.
        let html = r#"
            <html><head><title>Some Game [v9.9] [Dev] | F95zone</title></head><body>
            <h1 class="p-title-value">Some Game [v9.9] [Dev]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <b>Overview:</b><br>A game.<br>
            <b>Version</b>: 1.2.3<br>
            <b>OS</b>: Windows<br>
            </div></article>
            </body></html>
        "#;
        let info = parse_thread_page(html).unwrap();
        assert_eq!(info.version.as_deref(), Some("1.2.3"));
        assert!(info.title.contains("Some Game"));

        // Without a Version field in the post, the title bracket is the fallback.
        let html = r#"
            <html><body>
            <h1 class="p-title-value">Other Game [v0.6] [Dev]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">No version field here.</div></article>
            </body></html>
        "#;
        let info = parse_thread_page(html).unwrap();
        assert_eq!(info.version.as_deref(), Some("v0.6"));

        // Structured thread info rendered as a table: label and value are
        // separate cells (each on its own collected line), with no colon.
        let html = r#"
            <html><body>
            <h1 class="p-title-value">Table Game [v9.9] [Dev]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <table><tbody>
            <tr><td>Developer</td><td>Someone</td></tr>
            <tr><td>Version</td><td>2.0.0</td></tr>
            <tr><td>OS</td><td>Windows</td></tr>
            </tbody></table>
            </div></article>
            </body></html>
        "#;
        let info = parse_thread_page(html).unwrap();
        assert_eq!(info.version.as_deref(), Some("2.0.0"));

        // Label and value on adjacent lines (no colon at all).
        let html = r#"
            <html><body>
            <h1 class="p-title-value">Lines Game [v9.9] [Dev]</h1>
            <article class="message message-threadStarterPost"><div class="bbWrapper">
            <b>Version</b><br>3.1<br>
            </div></article>
            </body></html>
        "#;
        let info = parse_thread_page(html).unwrap();
        assert_eq!(info.version.as_deref(), Some("3.1"));
    }

    #[test]
    fn request_errors_are_distinguished_from_assessed_pages() {
        // Transport/status failures: worth surfacing when no candidate
        // could be verified (rate limits land here).
        for error in [
            "request failed: error sending request: operation timed out",
            "HTTP 403 Forbidden",
            "HTTP 429 Too Many Requests",
            "HTTP 503 Service Unavailable",
            "could not read page: error decoding response body",
            "The page is not an HTML page",
        ] {
            assert!(is_request_error(error), "{error}");
        }
        // A deleted/never-existent candidate is evidence against it, not
        // a transient failure: 404/410 are not request errors.
        for error in ["HTTP 404 Not Found", "HTTP 410 Gone"] {
            assert!(!is_request_error(error), "{error}");
        }
        // Pages that were fetched and assessed: the finder working as
        // designed, so the generic no-match message stays appropriate.
        for error in [
            "That thread is a mod, not a game thread",
            "That thread is a translation request, not a game thread",
            "That thread is upcoming (unreleased), not a game thread",
            "could not find a thread title (the page layout may have changed)",
            "The thread URL must be an https://f95zone.to/threads/ address",
        ] {
            assert!(!is_request_error(error), "{error}");
        }
    }

    #[test]
    fn duckduckgo_bot_check_page_is_detected() {
        assert!(search_was_blocked(
            r#"<div class="anomaly-modal">Unfortunately, bots use DuckDuckGo too.</div>"#
        ));
        // A normal results page (even one mentioning "anomaly" in a title)
        // is not the bot-check page.
        assert!(!search_was_blocked(
            r#"<a class="result__a" href="...">Anomaly Game [v1.0] - F95zone</a>"#
        ));
        assert!(!search_was_blocked("<html><body>No results</body></html>"));
    }

    #[test]
    fn rejects_lookalikes_and_dangerous_schemes() {
        for bad in [
            "https://f95zone.to.evil.com/threads/x",
            "https://f95zone.to@evil.com/threads/x",
            "https://evil.com/threads/x",
            "https://f95zone.to/login",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "",
        ] {
            assert!(normalize_thread_url(bad).is_none(), "accepted: {bad}");
        }
    }
}
