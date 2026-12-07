use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use reqwest::blocking::Client;
use scraper::{Html, Selector};

const USER_AGENT: &str = "z95/0.1 (personal use; manual checks only)";

#[derive(Debug, Clone)]
pub struct ThreadInfo {
    /// The thread title, e.g. "Some Game [v0.6] [Developer]".
    pub title: String,
    /// The version found in the title, if any.
    pub version: Option<String>,
}

pub fn build_client() -> Result<Client, String> {
    Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
}

/// Accepts a thread URL with or without the scheme and returns a normalized https URL.
/// Returns None if it does not point to an F95Zone thread.
pub fn normalize_thread_url(input: &str) -> Option<String> {
    let rest = input
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("www.");

    if rest.starts_with("f95zone.to/threads/") {
        Some(format!("https://{rest}"))
    } else {
        None
    }
}

pub fn fetch_thread(client: &Client, url: &str) -> Result<ThreadInfo, String> {
    let response = client
        .get(url)
        .send()
        .map_err(|e| format!("request failed: {e}"))?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }

    let body = response
        .text()
        .map_err(|e| format!("could not read page: {e}"))?;

    parse_thread_page(&body)
}

pub fn parse_thread_page(html: &str) -> Result<ThreadInfo, String> {
    let doc = Html::parse_document(html);

    // XenForo (which F95Zone uses) puts the thread title in h1.p-title-value.
    let title = first_text(&doc, "h1.p-title-value")
        .or_else(|| first_text(&doc, "title"))
        .ok_or_else(|| "could not find a thread title (the page layout may have changed)".to_string())?;

    let version = version_from_title(&title);
    Ok(ThreadInfo { title, version })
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
        Regex::new(r"\[\s*(v\d[^\]]*|\d+\.\d+[^\]]*)\]").unwrap()
    });
    let loose = LOOSE.get_or_init(|| Regex::new(r"(?i)\bv(\d+(?:\.\d+)+)").unwrap());

    if let Some(caps) = bracketed.captures(title) {
        return Some(caps[1].trim().to_string());
    }
    loose.captures(title).map(|caps| caps[1].to_string())
}
