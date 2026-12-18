use crate::subscriptions::write_atomic;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use futures_util::{StreamExt, stream};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufReader},
    path::Path,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

const MAX_FEED_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARTICLES: usize = 100;
const MAX_BODY_CHARS: usize = 32_000;

#[derive(Deserialize, Serialize)]
pub struct Feed {
    pub title: String,
    pub articles: Vec<Article>,
}

impl Feed {
    pub fn carry_tags_from(&mut self, previous: &Self) {
        let tagged: HashMap<_, _> = previous
            .articles
            .iter()
            .filter_map(|article| {
                Some((
                    (article.id.as_str(), article.title.as_str()),
                    article.tags.as_ref()?,
                ))
            })
            .collect();
        for article in &mut self.articles {
            article.tags = tagged
                .get(&(article.id.as_str(), article.title.as_str()))
                .map(|tags| (*tags).clone());
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Article {
    pub id: String,
    pub title: String,
    pub date: Option<DateTime<Utc>>,
    pub link: Option<String>,
    pub body: String,
    pub is_html: bool,
    // None is pending; an empty list means the model classified but didn't label it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

pub fn web_url(link: &str) -> Option<Url> {
    Url::parse(link)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

pub type Cache = HashMap<String, Feed>;
pub type FeedResult = (String, Result<Feed>);

pub fn load_cache(path: &Path) -> Result<Cache> {
    match File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(BufReader::new(file))?),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Cache::new()),
        Err(err) => Err(err.into()),
    }
}

pub fn save_cache(path: &Path, cache: &Cache) -> Result<()> {
    write_atomic(path, &serde_json::to_vec(cache)?)
}

pub fn refresh(urls: Vec<String>) -> Result<Receiver<FeedResult>> {
    let client = Client::builder()
        .user_agent(concat!("paperboy/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("feed-refresh".to_owned())
        .spawn(move || {
            runtime.block_on(async move {
                let client = &client;
                let mut results = stream::iter(urls)
                    .map(|url| async move {
                        let result = fetch(client, &url).await;
                        (url, result)
                    })
                    .buffer_unordered(8);
                while let Some(result) = results.next().await {
                    if sender.send(result).is_err() {
                        break;
                    }
                }
            });
        })?;
    Ok(receiver)
}

async fn fetch(client: &Client, url: &str) -> Result<Feed> {
    let url = Url::parse(url).map_err(|_| anyhow::anyhow!("invalid feed URL"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https"),
        "expected an HTTP(S) feed URL"
    );
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    let base = response.url().clone();
    ensure!(
        response.content_length().unwrap_or(0) <= MAX_FEED_BYTES as u64,
        "feed is too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            bytes.len() + chunk.len() <= MAX_FEED_BYTES,
            "feed is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    parse(&bytes, base.as_str())
}

fn parse(bytes: &[u8], base: &str) -> Result<Feed> {
    let feed = feed_rs::parser::Builder::new()
        .base_uri(Some(base))
        .build()
        .parse(bytes)
        .context("invalid RSS/Atom feed")?;
    let title = display_title(feed.title, "Untitled feed");
    let mut entries = feed.entries;
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.published.or(entry.updated)));
    let mut seen = HashSet::new();
    let articles = entries
        .into_iter()
        .filter_map(|entry| {
            if !seen.insert(entry.id.clone()) {
                return None;
            }
            let content = entry.content.as_ref().and_then(|content| {
                let kind = content.content_type.as_str();
                content
                    .body
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && is_readable(kind))
                    .map(|body| (body, is_html(kind)))
            });
            let (body, is_html) = content
                .or_else(|| {
                    entry.summary.as_ref().map(|summary| {
                        (
                            summary.content.as_str(),
                            is_html(summary.content_type.as_str()),
                        )
                    })
                })
                .unwrap_or_default();
            let link = entry
                .links
                .iter()
                .find(|link| {
                    matches!(link.rel.as_deref(), None | Some("alternate"))
                        && (link.href.starts_with("https://") || link.href.starts_with("http://"))
                })
                .map(|link| link.href.clone());
            Some(Article {
                id: entry.id,
                title: display_title(entry.title, "Untitled article"),
                date: entry.published.or(entry.updated),
                link,
                body: body.chars().take(MAX_BODY_CHARS).collect(),
                is_html,
                tags: None,
            })
        })
        .take(MAX_ARTICLES)
        .collect();
    Ok(Feed { title, articles })
}

fn is_html(kind: &str) -> bool {
    matches!(
        kind.split(';').next(),
        Some("text/html" | "application/xhtml+xml")
    )
}

fn is_readable(kind: &str) -> bool {
    kind.starts_with("text/") || is_html(kind)
}

fn display_title(text: Option<feed_rs::model::Text>, fallback: &str) -> String {
    let Some(text) = text else {
        return fallback.to_owned();
    };
    let title: String = text.content.chars().take(512).collect();
    let title = if is_html(text.content_type.as_str()) {
        html_text(&title, 512).unwrap_or(title)
    } else {
        title
    };
    let title = one_line(&title);
    if title.is_empty() {
        fallback.to_owned()
    } else {
        title
    }
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace()
        .flat_map(|s| [s, " "])
        .flat_map(str::chars)
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim_end()
        .to_owned()
}

pub fn html_text(html: &str, width: usize) -> std::result::Result<String, html2text::Error> {
    html2text::config::plain_no_decorate()
        .allow_width_overflow()
        .string_from_read(html.as_bytes(), width.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_full_rss_content_before_summary() {
        let xml = br#"<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/"><channel>
        <title>Sample RSS</title><item><title>Story</title><guid>one</guid><link>/story</link>
        <description>Short summary</description><content:encoded><![CDATA[<p>Full story &amp; details</p>]]></content:encoded>
        </item></channel></rss>"#;
        let feed = parse(xml, "https://example.com/feed").unwrap();
        let article = &feed.articles[0];
        assert_eq!(article.link.as_deref(), Some("https://example.com/story"));
        assert!(article.is_html);
        assert_eq!(
            html_text(&article.body, 80).unwrap().trim(),
            "Full story & details"
        );
    }

    #[test]
    fn legacy_cache_loads_and_refresh_keeps_tags_only_for_unchanged_headlines() {
        let old = r#"{"title":"Feed","articles":[
            {"id":"1","title":"One","date":null,"link":null,"body":"old","is_html":false},
            {"id":"2","title":"Two","date":null,"link":null,"body":"old","is_html":false},
            {"id":"3","title":"Three","date":null,"link":null,"body":"old","is_html":false}
        ]}"#;
        let mut previous: Feed = serde_json::from_str(old).unwrap();
        assert!(
            previous
                .articles
                .iter()
                .all(|article| article.tags.is_none())
        );
        previous.articles[0].tags = Some(vec!["local-news".to_owned()]);
        previous.articles[1].tags = Some(vec!["other-news".to_owned()]);
        previous.articles[2].tags = Some(Vec::new());

        let mut refreshed: Feed = serde_json::from_str(old).unwrap();
        refreshed.articles[0].body = "updated body".to_owned();
        refreshed.articles[1].title = "Updated headline".to_owned();
        refreshed.carry_tags_from(&previous);
        assert_eq!(refreshed.articles[0].tags, previous.articles[0].tags);
        assert!(refreshed.articles[1].tags.is_none());
        assert_eq!(refreshed.articles[2].tags, Some(Vec::new()));
    }

    #[test]
    fn keeps_atom_plain_text_and_sorts_newest_first() {
        let xml = br#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Sample Atom</title>
            <entry><id>old</id><title>Older</title><updated>2026-01-01T00:00:00Z</updated></entry>
            <entry><id>new</id><title>Newer</title><updated>2026-02-01T00:00:00Z</updated>
            <summary type="text">1 &lt; 2</summary></entry></feed>"#;
        let feed = parse(xml, "https://example.com/feed").unwrap();
        assert_eq!(feed.articles[0].title, "Newer");
        assert_eq!(feed.articles[0].body, "1 < 2");
        assert!(!feed.articles[0].is_html);
    }
}
