use crate::feeds;
use dom_smoothie::{Config, Readability, TextMode};
use encoding_rs::{Encoding, UTF_8};
use reqwest::{Client, Url, dns, header, redirect};
use std::{io, net::IpAddr, sync::Arc, time::Duration};

const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const MIN_TEXT_CHARS: usize = 180;
const MAX_TEXT_CHARS: usize = 4_000;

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
    if !allowed_url(&url) {
        return None;
    }
    let mut response = client
        .get(url)
        .header(header::ACCEPT, "text/html, application/xhtml+xml")
        .send()
        .await
        .ok()?;
    if !response.status().is_success()
        || response.content_length().unwrap_or(0) > MAX_PAGE_BYTES as u64
    {
        return None;
    }

    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?;
    let encoding = html_encoding(content_type)?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_PAGE_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    // The decoder also recognizes a BOM and lets it override the HTTP charset.
    let (html, _, _) = encoding.decode(&body);
    extract_text(&html)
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
}
