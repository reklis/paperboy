use crate::feeds;
use anyhow::{Context, Result, bail, ensure};
use dom_smoothie::{Config, Readability, TextMode};
use encoding_rs::{Encoding, UTF_8};
use reqwest::{Client, Url, dns, header, redirect};
use std::{
    io,
    net::IpAddr,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const MIN_TEXT_CHARS: usize = 180;
const MAX_TEXT_CHARS: usize = 4_000;
const MAX_MARKDOWN_CHARS: usize = 200_000;

pub fn client() -> reqwest::Result<Client> {
    Client::builder()
        .user_agent(concat!("paperboy/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        // Feed entries control these URLs. Use our resolver for the actual connection,
        // not just a preflight DNS check, and don't delegate resolution to a proxy.
        .no_proxy()
        .dns_resolver(Arc::new(PublicDns))
        .referer(false)
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > MAX_REDIRECTS || !allowed_url(attempt.url()) {
                attempt.error("Publisher redirect rejected")
            } else {
                attempt.follow()
            }
        }))
        .build()
}

pub async fn fetch(client: &Client, link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    let (_, html) = fetch_html(client, url).await.ok()?;
    extract_text(&html)
}

pub fn fetch_markdown_async(url: Url) -> Result<Receiver<Result<String>>> {
    ensure!(
        allowed_url(&url),
        "Only public HTTP(S) pages on standard ports can be fetched"
    );
    let client = client().context("could not build HTTP client")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("article-fetch".to_owned())
        .spawn(move || {
            let result = runtime.block_on(fetch_markdown(&client, url));
            let _ = sender.send(result);
        })?;
    Ok(receiver)
}

pub async fn fetch_markdown(client: &Client, url: Url) -> Result<String> {
    let (final_url, html) = fetch_html(client, url).await?;
    extract_markdown(&html, Some(final_url.as_str()))
        .context("could not extract readable content from page")
}

async fn fetch_html(client: &Client, url: Url) -> Result<(Url, String)> {
    ensure!(
        allowed_url(&url),
        "Only public HTTP(S) pages on standard ports can be fetched"
    );
    let mut response = client
        .get(url)
        .header(header::ACCEPT, "text/html, application/xhtml+xml")
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    let status = response.status();
    if !status.is_success() {
        bail!("HTTP {status}");
    }
    let final_url = response.url().clone();
    ensure!(
        response.content_length().unwrap_or(0) <= MAX_PAGE_BYTES as u64,
        "page is too large"
    );

    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .context("page did not specify a content type")?;
    let encoding = html_encoding(content_type).context("page is not HTML")?;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(body.len() + chunk.len() <= MAX_PAGE_BYTES, "page is too large");
        body.extend_from_slice(&chunk);
    }
    // The decoder also recognizes a BOM and lets it override the HTTP charset.
    let (html, _, _) = encoding.decode(&body);
    Ok((final_url, html.into_owned()))
}

fn html_encoding(content_type: &str) -> Option<&'static Encoding> {
    let mut parts = content_type.split(';');
    let media_type = parts.next()?.trim();
    if !media_type.eq_ignore_ascii_case("text/html")
        && !media_type.eq_ignore_ascii_case("application/xhtml+xml")
    {
        return None;
    }
    let encoding = parts
        .filter_map(|param| param.split_once('='))
        .find_map(|(name, value)| {
            name.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| Encoding::for_label(value.trim().trim_matches('"').as_bytes()))
                .flatten()
        });
    Some(encoding.unwrap_or(UTF_8))
}

fn extract_text(html: &str) -> Option<String> {
    let config = Config {
        max_elements_to_parse: 30_000,
        disable_json_ld: true,
        text_mode: TextMode::Formatted,
        strict_visibility: true,
        ..Config::default()
    };
    let article = Readability::new(html, None, Some(config))
        .ok()?
        .parse()
        .ok()?;
    let text: String = feeds::one_line(&article.text_content)
        .chars()
        .take(MAX_TEXT_CHARS)
        .collect();
    (text.chars().count() >= MIN_TEXT_CHARS).then_some(text)
}

fn extract_markdown(html: &str, url: Option<&str>) -> Option<String> {
    let config = Config {
        max_elements_to_parse: 30_000,
        disable_json_ld: true,
        text_mode: TextMode::Markdown,
        strict_visibility: true,
        ..Config::default()
    };
    let extracted = Readability::new(html, url, Some(config))
        .ok()
        .and_then(|mut readability| readability.parse().ok())
        .map(|article| clean_markdown(&article.text_content))
        .filter(|md| !md.is_empty());
    extracted.or_else(|| {
        let fallback = html2text::config::plain()
            .allow_width_overflow()
            .string_from_read(html.as_bytes(), 80)
            .ok()?;
        let cleaned = clean_markdown(&fallback);
        (!cleaned.is_empty()).then_some(cleaned)
    })
}

fn clean_markdown(raw: &str) -> String {
    let mut out = String::new();
    let mut blank_run = 0usize;
    for line in raw.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !out.is_empty() {
                blank_run += 1;
            }
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank_run > 0 {
                out.push('\n');
            }
        }
        blank_run = 0;
        out.push_str(trimmed);
    }
    out.chars().take(MAX_MARKDOWN_CHARS).collect()
}

fn allowed_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.port().is_none() // URL normalizes explicit default ports to None.
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            // The DNS resolver doesn't see IP literals. Check them here too.
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .map_or(true, public_ip)
        })
}

struct PublicDns;

impl dns::Resolve for PublicDns {
    fn resolve(&self, name: dns::Name) -> dns::Resolving {
        Box::pin(async move {
            let addrs: Vec<_> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|addr| public_ip(addr.ip()))
                .collect();
            if addrs.is_empty() {
                return Err(io::Error::other("No public publisher address").into());
            }
            Ok(Box::new(addrs.into_iter()) as dns::Addrs)
        })
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            // Only global unicast, excluding special-use and transition networks.
            let [first, second, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x01ff | 0x0db8) | (0x2002, _) | (0x3fff, 0..=0x0fff)
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::dns::Resolve;

    #[test]
    fn extracts_article_and_ignores_page_chrome() {
        let html = r#"
            <html><head><title>Library reopens</title></head><body>
            <nav><a href="/">Site navigation</a></nav>
            <article>
                <h1>Library reopens</h1>
                <p>The library reopened on Tuesday after a year of construction. The new wing adds space for community meetings, and the reading room will now stay open until nine on weekday evenings.</p>
                <p>Library &amp; city officials said the project was funded by a grant. Free workshops will begin next month, and the council plans to add a bus stop near the entrance before the winter.</p>
                <script>hiddenScript()</script>
                <p style="display:none">Hidden text</p>
            </article>
            <aside class="related">Recommended stories</aside>
            <footer>Site footer</footer>
            </body></html>"#;
        let text = extract_text(html).unwrap();
        assert!(text.contains("reopened on Tuesday"));
        assert!(text.contains("Library & city officials"));
        for noise in [
            "Site navigation",
            "hiddenScript",
            "Hidden text",
            "Recommended stories",
            "Site footer",
        ] {
            assert!(!text.contains(noise), "unexpected {noise} in {text}");
        }
    }

    #[test]
    fn rejects_empty_pages_and_caps_unicode_text() {
        assert!(extract_text("<html><p>Enable JavaScript.</p></html>").is_none());
        let html = format!(
            "<article><p>{}</p></article>",
            "図書館が開館しました。".repeat(500)
        );
        assert_eq!(extract_text(&html).unwrap().chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn checks_html_media_type_and_charset() {
        assert_eq!(html_encoding("text/html"), Some(UTF_8));
        let encoding = html_encoding("Application/XHTML+XML; Charset=\"windows-1252\"").unwrap();
        assert_eq!(encoding.decode(b"caf\xe9").0, "café");
        assert!(html_encoding("application/pdf").is_none());
    }

    #[test]
    fn only_allows_public_web_destinations() {
        for url in [
            "https://example.com/story",
            "http://93.184.215.14:80/",
            "http://[2606:4700::1]/",
        ] {
            assert!(allowed_url(&Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "file:///tmp/page",
            "https://name:pass@example.com/story",
            "https://example.com:8080/",
            "http://127.0.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fc00::1]/",
            "http://[fe80::1]/",
        ] {
            assert!(!allowed_url(&Url::parse(url).unwrap()), "{url}");
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert!(
            runtime
                .block_on(PublicDns.resolve("localhost".parse().unwrap()))
                .is_err()
        );
    }

    #[test]
    fn extracts_markdown_preserving_structure_and_falling_back_for_short_pages() {
        let html = r#"
            <html><head><title>Library reopens</title></head><body>
            <nav><a href="/">Site navigation</a></nav>
            <article>
                <h1>Library reopens</h1>
                <p>The library reopened on Tuesday after a year of construction. The new wing adds space for community meetings, and the reading room will now stay open until nine on weekday evenings.</p>
                <h2>Highlights</h2>
                <ul>
                    <li>Extended weekday hours</li>
                    <li><a href="/workshops">Free community workshops</a></li>
                </ul>
                <blockquote>Reading is for everyone.</blockquote>
                <script>hiddenScript()</script>
            </article>
            <footer>Site footer</footer>
            </body></html>"#;
        let md = extract_markdown(html, Some("https://example.com/news/library")).unwrap();
        assert!(md.contains("reopened on Tuesday"));
        assert!(md.contains("## Highlights") || md.contains("Highlights"));
        assert!(md.contains("Extended weekday hours"));
        assert!(md.contains("https://example.com/workshops"));
        assert!(md.contains("Reading is for everyone."));
        for noise in ["Site navigation", "hiddenScript", "Site footer"] {
            assert!(!md.contains(noise), "unexpected {noise} in {md}");
        }

        // Short page without an article wrapper falls back cleanly.
        let short = extract_markdown("<html><body><p>Short note.</p></body></html>", None).unwrap();
        assert!(short.contains("Short note."));

        // Private/local URLs are rejected before spawning a fetch.
        assert!(fetch_markdown_async(Url::parse("http://127.0.0.1/article").unwrap()).is_err());
    }
}
