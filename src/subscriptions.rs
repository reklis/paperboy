use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename = "opml")]
pub struct Opml {
    #[serde(rename = "@version", default = "opml_version")]
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<Head>,
    pub body: Body,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Head {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Body {
    #[serde(rename = "outline", default)]
    pub outlines: Vec<Outline>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Outline {
    #[serde(rename = "@text", skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(rename = "@title", skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(rename = "@xmlUrl", skip_serializing_if = "Option::is_none")]
    xml_url: Option<String>,
    #[serde(rename = "@htmlUrl", skip_serializing_if = "Option::is_none")]
    html_url: Option<String>,
    #[serde(rename = "@description", skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(rename = "outline", default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Outline>,
}

fn opml_version() -> String {
    "2.0".to_owned()
}

impl Default for Opml {
    fn default() -> Self {
        Self {
            version: opml_version(),
            head: Some(Head {
                title: Some("Paperboy subscriptions".to_owned()),
            }),
            body: Body::default(),
        }
    }
}

impl Opml {
    pub fn load(path: &Path) -> Result<Self> {
        let xml = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Self::parse(&xml).with_context(|| format!("parse {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, self.to_xml()?.as_bytes())
    }

    fn parse(xml: &str) -> Result<Self> {
        // Serde checks fields, not the document's root name.
        let mut reader = quick_xml::Reader::from_str(xml);
        reader.config_mut().trim_text(true);
        loop {
            use quick_xml::events::Event;
            match reader.read_event()? {
                Event::Start(tag) => {
                    ensure!(
                        tag.local_name().as_ref() == "opml",
                        "expected an OPML document"
                    );
                    break;
                }
                Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::DocType(_) => {}
                _ => anyhow::bail!("expected an OPML document"),
            }
        }
        Ok(quick_xml::de::from_str(xml)?)
    }

    fn to_xml(&self) -> Result<String> {
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        let mut serializer = quick_xml::se::Serializer::new(&mut xml);
        serializer.indent(' ', 2);
        self.serialize(serializer)?;
        xml.push('\n');
        Ok(xml)
    }

    pub fn children_mut(&mut self, parent: &[usize]) -> &mut Vec<Outline> {
        let mut children = &mut self.body.outlines;
        for &index in parent {
            children = &mut children[index].children;
        }
        children
    }

    pub fn feed_urls(&self) -> Vec<&str> {
        let mut urls = Vec::new();
        for outline in &self.body.outlines {
            outline.collect_urls(&mut urls);
        }
        urls
    }
}

impl Outline {
    pub fn folder(name: String) -> Self {
        Self {
            text: Some(name),
            title: None,
            kind: None,
            xml_url: None,
            html_url: None,
            description: None,
            children: Vec::new(),
        }
    }

    pub fn feed(url: String) -> Self {
        Self {
            kind: Some("rss".to_owned()),
            xml_url: Some(url.clone()),
            ..Self::folder(url)
        }
    }

    pub fn feed_url(&self) -> Option<&str> {
        self.xml_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn label(&self) -> &str {
        [self.text.as_deref(), self.title.as_deref(), self.feed_url()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("Untitled folder")
    }

    pub fn collect_urls<'a>(&'a self, urls: &mut Vec<&'a str>) {
        urls.extend(self.feed_url());
        for child in &self.children {
            child.collect_urls(urls);
        }
    }
}

pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    (|| -> Result<()> {
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(contents)?;
        file.persist(path)?;
        Ok(())
    })()
    .with_context(|| format!("write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_nested_opml_and_escapes_attributes() {
        let xml = r#"<?xml version="1.0"?><opml version="2.0"><head><title>Feeds</title></head><body>
          <outline text="News &amp; articles"><outline text="Local"><outline text="&quot;Tech&quot;" type="rss"
          xmlUrl="https://example.com/feed?a=1&amp;b=2" htmlUrl="https://example.com" description="Example"/></outline></outline>
          <outline title="Duplicate" type="rss" xmlUrl="https://example.com/feed?a=1&amp;b=2"/>
        </body></opml>"#;
        let opml = Opml::parse(xml).unwrap();
        assert_eq!(opml.feed_urls(), ["https://example.com/feed?a=1&b=2"; 2]);
        let news = &opml.body.outlines[0];
        assert_eq!(news.label(), "News & articles");
        assert_eq!(news.children[0].children[0].label(), "\"Tech\"");
        let exported = opml.to_xml().unwrap();
        assert!(exported.contains("&quot;Tech&quot;"));
        assert_eq!(
            Opml::parse(&exported).unwrap().body.outlines,
            opml.body.outlines
        );
    }

    #[test]
    fn rejects_non_opml_and_missing_body() {
        assert!(Opml::parse("<rss><body/></rss>").is_err());
        assert!(Opml::parse("<opml><head/></opml>").is_err());
    }
}
