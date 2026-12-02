use crate::{
    article_page,
    feeds::{self, Article, Cache, FeedResult},
    newspaper::Newspaper,
    subscriptions::{Opml, Outline},
};
use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::ListState;
use reqwest::Url;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Feeds,
    Articles,
    Preview,
}

impl Pane {
    const ALL: [Self; 3] = [Self::Feeds, Self::Articles, Self::Preview];

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Articles,
    Newspaper,
}

pub struct TreeRow {
    label: String,
    pub depth: usize,
    pub url: Option<String>,
    path: Vec<usize>,
    end: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionAction {
    AddFeed,
    NewFolder,
    Unsubscribe,
    DeleteFolder,
}

impl SubscriptionAction {
    pub fn is_removal(self) -> bool {
        matches!(self, Self::Unsubscribe | Self::DeleteFolder)
    }
}

pub struct SubscriptionDialog {
    pub action: SubscriptionAction,
    pub context: String,
    pub input: String,
    pub warning: Option<&'static str>,
    pub error: Option<String>,
}

struct Refresh {
    results: Receiver<FeedResult>,
    total: usize,
    processed: usize,
    failed: usize,
}

struct PageFetch {
    key: ArticleKey,
    result: Receiver<Result<String>>,
}

pub enum KeyAction {
    Continue,
    Quit,
    Open(Url),
    Yank(Url),
}

type ArticleKey = (String, String);

struct SearchInput {
    query: String,
    original_selection: Option<ArticleKey>,
    original_focus: Pane,
}

pub struct App {
    pub view: View,
    pub newspaper: Newspaper,
    pub focus: Pane,
    pub tree: Vec<TreeRow>,
    pub visible: Vec<usize>,
    expanded: HashSet<Vec<usize>>,
    pub feed_list: ListState,
    pub article_list: ListState,
    pub preview_scroll: usize,
    pub preview_revision: u64,
    pub heights: [usize; 3],
    pub article_heights: Vec<usize>,
    opml: Opml,
    subscriptions_path: PathBuf,
    pub subscription_dialog: Option<SubscriptionDialog>,
    urls: Vec<String>,
    scope_urls: HashSet<String>,
    articles: Vec<(String, usize)>,
    cache: Cache,
    cache_path: PathBuf,
    cache_dirty: bool,
    errors: HashMap<String, String>,
    refresh: Option<Refresh>,
    pending_refresh: Vec<String>,
    fetched_pages: HashMap<ArticleKey, String>,
    show_fetched_page: HashSet<ArticleKey>,
    page_fetch: Option<PageFetch>,
    status: String,
    notice: Option<String>,
    search: String,
    search_input: Option<SearchInput>,
    awaiting_g: bool,
}

impl App {
    pub fn new(opml: Opml, subscriptions_path: PathBuf, cache_path: PathBuf) -> Self {
        let urls = subscription_urls(&opml);
        let (mut cache, cache_error) = match feeds::load_cache(&cache_path) {
            Ok(cache) => (cache, false),
            Err(_) => (Cache::new(), true),
        };
        cache.retain(|url, _| urls.binary_search(url).is_ok());
        let status = if cache_error {
            "Could not read article cache · press r to refresh"
        } else if cache.is_empty() {
            "No cached articles · press r to refresh"
        } else {
            "Showing cached articles · press r to refresh"
        }
        .to_owned();
        let tree = build_tree(&opml);
        let mut app = Self {
            view: View::Articles,
            newspaper: Newspaper::new(cache_path.with_file_name("newspaper")),
            focus: Pane::Feeds,
            tree,
            visible: Vec::new(),
            expanded: HashSet::new(),
            feed_list: ListState::default().with_selected(Some(0)),
            article_list: ListState::default(),
            preview_scroll: 0,
            preview_revision: 0,
            heights: [1; 3],
            article_heights: Vec::new(),
            opml,
            subscriptions_path,
            subscription_dialog: None,
            scope_urls: urls.iter().cloned().collect(),
            urls,
            articles: Vec::new(),
            cache,
            cache_path,
            cache_dirty: false,
            errors: HashMap::new(),
            refresh: None,
            pending_refresh: Vec::new(),
            fetched_pages: HashMap::new(),
            show_fetched_page: HashSet::new(),
            page_fetch: None,
            status,
            notice: None,
            search: String::new(),
            search_input: None,
            awaiting_g: false,
        };
        app.rebuild_tree();
        app.rebuild_articles(None);
        app
    }

    pub fn refresh(&mut self) {
        if self.refresh.is_some() || self.urls.is_empty() {
            return;
        }
        self.pending_refresh.clear();
        self.start_refresh(self.urls.clone());
    }

    fn start_refresh(&mut self, urls: Vec<String>) {
        let total = urls.len();
        match feeds::refresh(urls) {
            Ok(results) => {
                self.refresh = Some(Refresh {
                    results,
                    total,
                    processed: 0,
                    failed: 0,
                });
            }
            Err(err) => self.status = format!("Could not start refresh: {err}"),
        }
    }

    pub fn poll_feeds(&mut self) -> bool {
        if self.refresh.is_none() {
            if self.pending_refresh.is_empty() {
                return false;
            }
            let urls = std::mem::take(&mut self.pending_refresh);
            self.start_refresh(urls);
            return true;
        }
        let selection = self.selected_key();
        let refresh = self.refresh.as_mut().unwrap();
        let previous = refresh.processed;
        let mut rebuild = false;
        let done = loop {
            match refresh.results.try_recv() {
                Ok((url, result)) => {
                    refresh.processed += 1;
                    refresh.failed += usize::from(result.is_err());
                    // A refresh may have started before this subscription was removed.
                    if self.urls.binary_search(&url).is_err() {
                        continue;
                    }
                    match result {
                        Ok(feed) => {
                            self.errors.remove(&url);
                            rebuild |= self.scope_urls.contains(&url);
                            self.cache.insert(url, feed);
                            self.cache_dirty = true;
                        }
                        Err(err) => {
                            self.errors.insert(url, err.to_string());
                        }
                    }
                }
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        let changed = previous != refresh.processed;
        if rebuild {
            self.rebuild_articles(selection);
        }
        if done {
            let refresh = self.refresh.take().unwrap();
            self.status = format!(
                "{} of {} feeds updated",
                refresh.processed - refresh.failed,
                refresh.total,
            );
            if refresh.processed != refresh.total {
                self.status.push_str(" · refresh interrupted");
            } else if refresh.failed != 0 {
                self.status
                    .push_str(&format!(" · {} failed", refresh.failed));
            }
            if self.flush_cache().is_err() {
                self.status.push_str(" · could not save article cache");
            }
        }
        done || changed
    }

    pub fn poll_page(&mut self) -> bool {
        let Some(fetch) = self.page_fetch.as_ref() else {
            return false;
        };
        let outcome = match fetch.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("page fetch stopped unexpectedly")))
            }
        };
        let fetch = self.page_fetch.take().unwrap();
        if self.urls.binary_search(&fetch.key.0).is_err() {
            return true;
        }
        let selected = self.selected_key().as_ref() == Some(&fetch.key);
        match outcome.unwrap() {
            Ok(markdown) => {
                self.fetched_pages.insert(fetch.key.clone(), markdown);
                self.show_fetched_page.insert(fetch.key);
                if selected {
                    self.invalidate_preview(true);
                    self.set_notice("Loaded full article · press Enter for RSS preview");
                }
            }
            Err(err) => {
                if selected {
                    self.invalidate_preview(false);
                    self.set_notice(format!("Could not fetch page: {err:#}"));
                }
            }
        }
        true
    }

    pub fn selected_article_page(&self) -> Option<&str> {
        let key = self.selected_key()?;
        if !self.show_fetched_page.contains(&key) {
            return None;
        }
        self.fetched_pages.get(&key).map(String::as_str)
    }

    pub fn is_fetching_selected_page(&self) -> bool {
        self.page_fetch
            .as_ref()
            .is_some_and(|fetch| self.selected_key().as_ref() == Some(&fetch.key))
    }

    fn toggle_article_page(&mut self) {
        let Some(key) = self.selected_key() else {
            self.set_notice("No article selected");
            return;
        };
        if self
            .page_fetch
            .as_ref()
            .is_some_and(|fetch| fetch.key == key)
        {
            self.set_notice("Already fetching article page…");
            return;
        }
        if self.fetched_pages.contains_key(&key) {
            if !self.show_fetched_page.remove(&key) {
                self.show_fetched_page.insert(key);
                self.set_notice("Showing full article · press Enter for RSS preview");
            } else {
                self.set_notice("Showing RSS preview · press Enter for full article");
            }
            self.invalidate_preview(true);
            return;
        }
        let url = match self.selected_web_url() {
            Ok(url) => url,
            Err(notice) => {
                self.set_notice(notice);
                return;
            }
        };
        match article_page::fetch_markdown_async(url) {
            Ok(result) => {
                self.page_fetch = Some(PageFetch { key, result });
                self.invalidate_preview(false);
            }
            Err(err) => self.set_notice(format!("Could not fetch page: {err:#}")),
        }
    }

    pub fn flush_cache(&mut self) -> anyhow::Result<()> {
        if self.cache_dirty {
            feeds::save_cache(&self.cache_path, &self.cache)?;
            self.cache_dirty = false;
        }
        Ok(())
    }

    pub fn set_notice(&mut self, notice: impl Into<String>) {
        self.notice = Some(notice.into());
    }

    pub fn status(&self) -> String {
        if let Some(notice) = &self.notice {
            notice.clone()
        } else if self.is_fetching_selected_page() {
            "Fetching article page…".to_owned()
        } else if let Some(refresh) = &self.refresh {
            format!("Refreshing feeds {}/{}", refresh.processed, refresh.total)
        } else if self.urls.is_empty() {
            "No subscriptions · press a in Feeds to add one, or import an OPML file".to_owned()
        } else if let Some(error) = self
            .selected_row()
            .url
            .as_ref()
            .and_then(|url| self.errors.get(url))
        {
            format!("Feed refresh failed: {error} · showing cached articles if available")
        } else {
            self.status.clone()
        }
    }

    pub fn newspaper_status(&self) -> String {
        self.notice
            .clone()
            .unwrap_or_else(|| self.newspaper.status(&self.cache, self.refresh.is_some()))
    }

    pub fn open_newspaper_story(&mut self, index: usize) -> KeyAction {
        self.awaiting_g = false;
        let Some(story) = self
            .newspaper
            .edition
            .as_ref()
            .and_then(|edition| edition.stories.get(index))
        else {
            return KeyAction::Continue;
        };
        if let Some(url) = story.web_url() {
            KeyAction::Open(url)
        } else {
            self.set_notice("No valid article link saved for this story");
            KeyAction::Continue
        }
    }

    pub fn selected_row(&self) -> &TreeRow {
        &self.tree[self.selected_node()]
    }

    pub fn folder_expanded(&self, index: usize) -> bool {
        self.expanded.contains(&self.tree[index].path)
    }

    pub fn row_label(&self, index: usize) -> &str {
        let row = &self.tree[index];
        row.url
            .as_ref()
            .filter(|url| **url == row.label)
            .and_then(|url| self.cache.get(url))
            .map(|feed| feed.title.as_str())
            .unwrap_or(&row.label)
    }

    fn selected_node(&self) -> usize {
        self.visible[self.feed_list.selected().unwrap_or(0)]
    }

    pub fn articles(&self) -> impl Iterator<Item = (&Article, &str)> {
        self.articles
            .iter()
            .map(|(url, index)| self.article_at(url, *index))
    }

    pub fn article_count(&self) -> usize {
        self.articles.len()
    }

    pub fn selected_article(&self) -> Option<(&Article, &str)> {
        let (url, index) = self.articles.get(self.article_list.selected()?)?;
        Some(self.article_at(url, *index))
    }

    fn article_at(&self, url: &str, index: usize) -> (&Article, &str) {
        let feed = &self.cache[url];
        (&feed.articles[index], &feed.title)
    }

    fn selected_web_url(&self) -> Result<Url, &'static str> {
        let (article, _) = self.selected_article().ok_or("No article selected")?;
        let link = article.link.as_deref().ok_or("This article has no link")?;
        feeds::web_url(link).ok_or("This article has no valid HTTP(S) link")
    }

    fn selected_key(&self) -> Option<ArticleKey> {
        let (url, index) = self.articles.get(self.article_list.selected()?)?;
        Some((url.clone(), self.cache[url].articles[*index].id.clone()))
    }

    fn rebuild_tree(&mut self) {
        self.visible.clear();
        let mut index = 0;
        while let Some(row) = self.tree.get(index) {
            self.visible.push(index);
            index = if index == 0 || self.folder_expanded(index) || row.url.is_some() {
                index + 1
            } else {
                row.end
            };
        }
    }

    fn select_scope(&mut self) {
        let node = self.selected_node();
        let end = if self.tree[node].url.is_some() {
            node + 1
        } else {
            self.tree[node].end
        };
        self.scope_urls = self.tree[node..end]
            .iter()
            .filter_map(|row| row.url.clone())
            .collect();
        self.article_list = ListState::default();
        self.rebuild_articles(None);
    }

    fn rebuild_articles(&mut self, keep: Option<ArticleKey>) {
        self.article_heights.clear();
        let (phrase, exclude) = self.headline_filter();
        let phrase = phrase.to_lowercase();
        self.articles = self
            .scope_urls
            .iter()
            .filter_map(|url| Some((url, self.cache.get(url)?)))
            .flat_map(|(url, feed)| {
                feed.articles
                    .iter()
                    .enumerate()
                    .filter(|(_, article)| {
                        phrase.is_empty()
                            || (article.title.to_lowercase().contains(&phrase) != exclude)
                    })
                    .map(|(index, _)| (url.clone(), index))
            })
            .collect();
        self.articles.sort_unstable_by(|(u1, i1), (u2, i2)| {
            self.cache[u2].articles[*i2]
                .date
                .cmp(&self.cache[u1].articles[*i1].date)
                .then_with(|| u1.cmp(u2))
                .then_with(|| i1.cmp(i2))
        });
        let found = keep.and_then(|(url, id)| {
            self.articles
                .iter()
                .position(|(u, i)| *u == url && self.cache[u].articles[*i].id == id)
        });
        self.article_list
            .select(found.or_else(|| (!self.articles.is_empty()).then_some(0)));
        self.invalidate_preview(found.is_none());
    }

    fn invalidate_preview(&mut self, reset_scroll: bool) {
        self.preview_revision = self.preview_revision.wrapping_add(1);
        if reset_scroll {
            self.preview_scroll = 0;
        }
    }

    fn toggle_folder(&mut self) {
        let index = self.selected_node();
        if index == 0 || self.tree[index].url.is_some() || self.tree[index].end == index + 1 {
            return;
        }
        let path = &self.tree[index].path;
        if !self.expanded.remove(path) {
            self.expanded.insert(path.clone());
        }
        self.rebuild_tree();
    }

    fn subscription_destination(&self) -> usize {
        let index = self.selected_node();
        let row = &self.tree[index];
        if row.url.is_none() {
            return index;
        }
        let (_, parent) = row.path.split_last().unwrap();
        self.tree[..index]
            .iter()
            .rposition(|row| row.url.is_none() && parent.starts_with(&row.path))
            .unwrap_or(0)
    }

    fn begin_subscription_removal(&mut self) {
        let index = self.selected_node();
        let row = &self.tree[index];
        let action = if index == 0 {
            self.set_notice("Select a feed or folder to remove");
            return;
        } else if row.url.is_none() {
            SubscriptionAction::DeleteFolder
        } else if row.end != index + 1 {
            self.set_notice("Cannot unsubscribe from a feed with nested entries");
            return;
        } else {
            SubscriptionAction::Unsubscribe
        };
        self.begin_subscription_edit(action);
    }

    fn begin_subscription_edit(&mut self, action: SubscriptionAction) {
        let index = if action.is_removal() {
            self.selected_node()
        } else {
            self.subscription_destination()
        };
        let row = &self.tree[index];
        let label = self.row_label(index);
        let context = match (action, &row.url) {
            (SubscriptionAction::Unsubscribe, Some(url)) if url != label => {
                format!("{label} ({url})")
            }
            _ => label.to_owned(),
        };
        self.subscription_dialog = Some(SubscriptionDialog {
            action,
            context,
            input: String::new(),
            warning: (action == SubscriptionAction::DeleteFolder && row.end > index + 1)
                .then_some("Also removes all feeds and subfolders inside."),
            error: None,
        });
    }

    fn edit_subscription(&mut self, key: KeyEvent) {
        let dialog = self.subscription_dialog.as_mut().unwrap();
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code == KeyCode::Char('u') && !dialog.action.is_removal() {
                dialog.input.clear();
                dialog.error = None;
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.subscription_dialog = None,
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                let mut dialog = self.subscription_dialog.take().unwrap();
                if let Err(err) = self.apply_subscription_edit(dialog.action, dialog.input.trim()) {
                    dialog.error = Some(format!("{err:#}"));
                    self.subscription_dialog = Some(dialog);
                }
            }
            KeyCode::Backspace if !dialog.action.is_removal() => {
                dialog.input.pop();
                dialog.error = None;
            }
            KeyCode::Char(c) if !c.is_control() && !dialog.action.is_removal() => {
                dialog.input.push(c);
                dialog.error = None;
            }
            _ => {}
        }
    }

    pub fn paste(&mut self, text: &str) -> KeyAction {
        let text = feeds::one_line(text.trim());
        if let Some(dialog) = &mut self.subscription_dialog {
            if !dialog.action.is_removal() {
                dialog.input.push_str(&text);
                dialog.error = None;
            }
        } else if let Some(input) = &mut self.search_input {
            input.query.push_str(&text);
            self.rebuild_articles(self.selected_key());
        }
        KeyAction::Continue
    }

    fn apply_subscription_edit(&mut self, action: SubscriptionAction, input: &str) -> Result<()> {
        let mut opml = self.opml.clone();
        let mut added_url = None;
        let mut removed_path = None;
        let selection = if action.is_removal() {
            let path = &self.selected_row().path;
            let (&index, parent) = path.split_last().unwrap();
            opml.children_mut(parent).remove(index);
            removed_path = Some(path.clone());
            parent.to_vec()
        } else {
            let outline = match action {
                SubscriptionAction::AddFeed => {
                    let url = subscription_url(input).context("Enter a valid HTTP(S) feed URL")?;
                    ensure!(
                        !self
                            .urls
                            .iter()
                            .any(|s| subscription_url(s).as_ref() == Some(&url)),
                        "Already subscribed to this feed"
                    );
                    let url = url.to_string();
                    added_url = Some(url.clone());
                    Outline::feed(url)
                }
                SubscriptionAction::NewFolder => {
                    ensure!(!input.is_empty(), "Enter a folder name");
                    Outline::folder(input.to_owned())
                }
                SubscriptionAction::Unsubscribe | SubscriptionAction::DeleteFolder => {
                    unreachable!()
                }
            };
            let mut path = self.tree[self.subscription_destination()].path.clone();
            let children = opml.children_mut(&path);
            path.push(children.len());
            children.push(outline);
            path
        };
        opml.save(&self.subscriptions_path)
            .context("Could not save subscriptions")?;

        if let Some(path) = removed_path {
            let (&index, parent) = path.split_last().unwrap();
            self.expanded = self
                .expanded
                .drain()
                .filter_map(|mut expanded| {
                    if expanded.starts_with(&path) {
                        return None;
                    }
                    // Later siblings and their descendants shift up.
                    if expanded.starts_with(parent)
                        && let Some(sibling) = expanded.get_mut(parent.len())
                        && *sibling > index
                    {
                        *sibling -= 1;
                    }
                    Some(expanded)
                })
                .collect();
        }
        for len in 1..selection.len() {
            self.expanded.insert(selection[..len].to_vec());
        }
        self.tree = build_tree(&opml);
        self.opml = opml;
        self.urls = subscription_urls(&self.opml);
        let cached = self.cache.len();
        self.cache
            .retain(|url, _| self.urls.binary_search(url).is_ok());
        let pruned = self.cache.len() != cached;
        self.cache_dirty |= pruned;
        self.errors
            .retain(|url, _| self.urls.binary_search(url).is_ok());
        self.pending_refresh
            .retain(|url| self.urls.binary_search(url).is_ok());
        self.fetched_pages
            .retain(|(url, _), _| self.urls.binary_search(url).is_ok());
        self.show_fetched_page
            .retain(|(url, _)| self.urls.binary_search(url).is_ok());
        if let Some(url) = added_url {
            self.pending_refresh.push(url);
        }
        self.rebuild_tree();
        self.feed_list.select(
            self.visible
                .iter()
                .position(|&index| self.tree[index].path == selection),
        );
        self.select_scope();
        // A feed may have been removed while the cache was otherwise idle.
        let mut message = match action {
            SubscriptionAction::AddFeed => "Feed added",
            SubscriptionAction::NewFolder => "Folder created",
            SubscriptionAction::Unsubscribe => "Unsubscribed",
            SubscriptionAction::DeleteFolder => "Folder deleted",
        }
        .to_owned();
        if pruned && self.flush_cache().is_err() {
            message.push_str(" · could not save article cache");
        }
        if action == SubscriptionAction::AddFeed {
            // Don't mask refresh progress or an error fetching the new feed.
            self.status = message;
        } else {
            self.set_notice(message);
        }
        Ok(())
    }

    pub fn search_query(&self) -> (&str, bool) {
        match &self.search_input {
            Some(input) => (&input.query, true),
            None => (&self.search, false),
        }
    }

    fn headline_filter(&self) -> (&str, bool) {
        let query = self.search_query().0.trim();
        match query.strip_prefix('-') {
            Some(phrase) => (phrase.trim_start(), true),
            None => (query, false),
        }
    }

    pub fn has_search_filter(&self) -> bool {
        !self.headline_filter().0.is_empty()
    }

    fn begin_search(&mut self) {
        self.search_input = Some(SearchInput {
            query: self.search.clone(),
            original_selection: self.selected_key(),
            original_focus: self.focus,
        });
        self.focus = Pane::Articles;
    }

    fn edit_search(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code != KeyCode::Char('u') {
                return;
            }
            self.search_input.as_mut().unwrap().query.clear();
        } else {
            let query = &mut self.search_input.as_mut().unwrap().query;
            match key.code {
                KeyCode::Enter => {
                    self.search = query.trim().to_owned();
                    self.search_input = None;
                    return;
                }
                KeyCode::Esc => {
                    let input = self.search_input.take().unwrap();
                    self.focus = input.original_focus;
                    self.rebuild_articles(input.original_selection);
                    return;
                }
                KeyCode::Backspace => {
                    query.pop();
                }
                KeyCode::Char(c) if !c.is_control() => query.push(c),
                _ => return,
            }
        }
        self.rebuild_articles(self.selected_key());
    }

    pub fn key(&mut self, key: KeyEvent) -> KeyAction {
        self.notice = None;
        let pending_g = std::mem::take(&mut self.awaiting_g);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return KeyAction::Quit;
        }
        if self.subscription_dialog.is_some() {
            self.edit_subscription(key);
            return KeyAction::Continue;
        }
        if self.search_input.is_some() {
            self.edit_search(key);
            return KeyAction::Continue;
        }
        if !ctrl {
            match key.code {
                KeyCode::Char('q') => return KeyAction::Quit,
                KeyCode::Char('1' | '2') => {
                    self.view = if key.code == KeyCode::Char('1') {
                        View::Articles
                    } else {
                        View::Newspaper
                    };
                    return KeyAction::Continue;
                }
                KeyCode::Char('r') => {
                    self.refresh();
                    return KeyAction::Continue;
                }
                _ => {}
            }
        }
        if self.view == View::Newspaper {
            self.awaiting_g = !ctrl && !pending_g && key.code == KeyCode::Char('g');
            self.newspaper
                .key(key, &self.cache, self.refresh.is_some(), pending_g);
            return KeyAction::Continue;
        }
        if ctrl {
            match key.code {
                KeyCode::Char('d') => self.page(1, true),
                KeyCode::Char('u') => self.page(-1, true),
                _ => {}
            }
            return KeyAction::Continue;
        }
        match key.code {
            KeyCode::Char('/') => self.begin_search(),
            KeyCode::Esc if !self.search.is_empty() => {
                self.search.clear();
                self.rebuild_articles(self.selected_key());
            }
            KeyCode::Char('o' | 'y') => match self.selected_web_url() {
                Ok(url) if key.code == KeyCode::Char('y') => return KeyAction::Yank(url),
                Ok(url) => return KeyAction::Open(url),
                Err(notice) => self.set_notice(notice),
            },
            KeyCode::Char('h') | KeyCode::Left => {
                self.focus = Pane::ALL[self.focus.index().saturating_sub(1)]
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.focus = Pane::ALL[(self.focus.index() + 1).min(2)]
            }
            KeyCode::Tab => self.focus = Pane::ALL[(self.focus.index() + 1) % 3],
            KeyCode::BackTab => self.focus = Pane::ALL[(self.focus.index() + 2) % 3],
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1),
            KeyCode::PageDown => self.page(1, false),
            KeyCode::PageUp => self.page(-1, false),
            KeyCode::Char('g') if pending_g => self.jump(0),
            KeyCode::Char('g') => self.awaiting_g = true,
            KeyCode::Home => self.jump(0),
            KeyCode::Char('G') | KeyCode::End => self.jump(usize::MAX),
            KeyCode::Char('a' | 'f' | 'd') | KeyCode::Delete
                if self.focus == Pane::Feeds && key.kind == KeyEventKind::Press =>
            {
                match key.code {
                    KeyCode::Char('a') => self.begin_subscription_edit(SubscriptionAction::AddFeed),
                    KeyCode::Char('f') => {
                        self.begin_subscription_edit(SubscriptionAction::NewFolder)
                    }
                    _ => self.begin_subscription_removal(),
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == Pane::Feeds => {
                self.toggle_folder()
            }
            KeyCode::Enter if self.focus == Pane::Articles => self.focus = Pane::Preview,
            KeyCode::Enter if self.focus == Pane::Preview && key.kind == KeyEventKind::Press => {
                self.toggle_article_page()
            }
            _ => {}
        }
        KeyAction::Continue
    }

    fn page(&mut self, direction: isize, half: bool) {
        let rows = self.heights[self.focus.index()] / if half { 2 } else { 1 };
        let rows = rows.max(1);
        if self.focus != Pane::Articles || self.article_heights.is_empty() {
            self.move_by(direction * rows as isize);
            return;
        }

        let selected = self.article_list.selected().unwrap_or(0);
        let mut target = selected;
        let mut remaining = rows;
        while let Some(next) = target
            .checked_add_signed(direction)
            .filter(|&next| next < self.article_heights.len())
        {
            let height = self.article_heights[target.min(next)];
            if height > remaining && target != selected {
                break;
            }
            target = next;
            remaining = remaining.saturating_sub(height);
            if remaining == 0 {
                break;
            }
        }
        self.jump(target);
    }

    fn move_by(&mut self, delta: isize) {
        let position = match self.focus {
            Pane::Feeds => self.feed_list.selected().unwrap_or(0),
            Pane::Articles => self.article_list.selected().unwrap_or(0),
            Pane::Preview => self.preview_scroll,
        };
        self.jump(position.saturating_add_signed(delta));
    }

    fn jump(&mut self, position: usize) {
        match self.focus {
            Pane::Feeds => {
                let next = Some(position.min(self.visible.len() - 1));
                if self.feed_list.selected() != next {
                    self.feed_list.select(next);
                    self.select_scope();
                }
            }
            Pane::Articles if !self.articles.is_empty() => {
                let next = Some(position.min(self.articles.len() - 1));
                if self.article_list.selected() != next {
                    self.article_list.select(next);
                    self.invalidate_preview(true);
                }
            }
            Pane::Preview => self.preview_scroll = position,
            Pane::Articles => {}
        }
    }
}

fn subscription_urls(opml: &Opml) -> Vec<String> {
    let mut urls: Vec<_> = opml.feed_urls().into_iter().map(str::to_owned).collect();
    urls.sort_unstable();
    urls.dedup();
    urls
}

fn subscription_url(input: &str) -> Option<Url> {
    if input.chars().any(char::is_whitespace) {
        return None;
    }
    let mut url = feeds::web_url(input)?;
    url.set_fragment(None);
    Some(url)
}

fn build_tree(opml: &Opml) -> Vec<TreeRow> {
    let mut rows = vec![TreeRow {
        label: "All feeds".to_owned(),
        depth: 0,
        url: None,
        path: Vec::new(),
        end: 0,
    }];
    add_rows(&mut rows, &opml.body.outlines, &mut Vec::new());
    rows[0].end = rows.len();
    rows
}

fn add_rows(rows: &mut Vec<TreeRow>, outlines: &[Outline], path: &mut Vec<usize>) {
    for (child, outline) in outlines.iter().enumerate() {
        let index = rows.len();
        path.push(child);
        rows.push(TreeRow {
            label: outline.label().to_owned(),
            depth: path.len() - 1,
            url: outline.feed_url().map(str::to_owned),
            path: path.clone(),
            end: 0,
        });
        add_rows(rows, &outline.children, path);
        rows[index].end = rows.len();
        path.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feeds.opml");
        std::fs::write(&path, r#"<opml><body><outline text="Folder">
          <outline text="Nested"><outline text="Yes" xmlUrl="https://example.com/a"/></outline></outline>
          <outline text="No" xmlUrl="https://example.com/b"/></body></opml>"#).unwrap();
        let mut app = App::new(
            Opml::load(&path).unwrap(),
            path,
            dir.path().join("cache.json"),
        );
        assert_eq!(app.visible.len(), 3);
        for url in app.urls.clone() {
            let article = Article {
                id: "id".to_owned(),
                title: url.clone(),
                date: None,
                link: None,
                body: String::new(),
                is_html: false,
            };
            app.cache.insert(
                url,
                feeds::Feed {
                    title: "Test".to_owned(),
                    articles: vec![article],
                },
            );
        }
        app.rebuild_articles(None);
        app
    }

    fn press(app: &mut App, code: KeyCode) -> KeyAction {
        app.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_query(app: &mut App, text: &str) {
        for c in text.chars() {
            assert!(matches!(press(app, KeyCode::Char(c)), KeyAction::Continue));
        }
    }

    #[test]
    fn creates_folders_and_adds_subscriptions_to_the_selected_container() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/subscriptions.opml");
        let cache = dir.path().join("cache.json");
        let mut app = App::new(Opml::default(), path.clone(), cache.clone());
        assert!(app.status().contains("press a in Feeds"));

        press(&mut app, KeyCode::Char('f'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.subscription_dialog.as_ref().unwrap().error.as_deref(),
            Some("Enter a folder name")
        );
        type_query(&mut app, "News & notes");
        press(&mut app, KeyCode::Enter);
        let saved = Opml::load(&path).unwrap();
        assert_eq!(saved.body.outlines[0].label(), "News & notes");
        assert!(saved.body.outlines[0].children.is_empty());
        assert_eq!(app.selected_row().label, "News & notes");

        press(&mut app, KeyCode::Char('a'));
        type_query(&mut app, "file:///tmp/feed.xml");
        press(&mut app, KeyCode::Enter);
        assert!(
            app.subscription_dialog
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("HTTP(S)")
        );
        assert!(Opml::load(&path).unwrap().feed_urls().is_empty());
        app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        let url = "https://example.com/feed?a=1&b=2";
        app.paste(&format!("{url}\n"));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_row().url.as_deref(), Some(url));
        assert_eq!(app.selected_row().depth, 1);
        assert_eq!(app.pending_refresh, [url]);

        press(&mut app, KeyCode::Char('f'));
        assert_eq!(
            app.subscription_dialog.as_ref().unwrap().context,
            "News & notes"
        );
        type_query(&mut app, "Local");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_row().label, "Local");
        press(&mut app, KeyCode::Char('a'));
        app.paste("https://EXAMPLE.COM/feed?a=1&b=2#rss");
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.subscription_dialog.as_ref().unwrap().error.as_deref(),
            Some("Already subscribed to this feed")
        );
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.selected_row().label, "Local");

        let saved = Opml::load(&path).unwrap();
        let children = &saved.body.outlines[0].children;
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].feed_url(), Some(url));
        assert_eq!(children[1].label(), "Local");
        let reopened = App::new(saved, path, cache);
        assert_eq!(reopened.urls, [url]);
    }

    #[test]
    fn unsubscribe_confirms_and_keeps_remaining_folders_and_duplicate_urls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("subscriptions.opml");
        let cache = dir.path().join("cache.json");
        let url = "https://example.com/rss";
        let mut opml = Opml::default();
        opml.body.outlines = vec![
            Outline::feed(url.to_owned()),
            Outline::folder("Other".to_owned()),
        ];
        opml.children_mut(&[1]).push(Outline::feed(url.to_owned()));
        opml.save(&path).unwrap();
        let mut app = App::new(opml, path.clone(), cache.clone());
        let feed = || feeds::Feed {
            title: "Portal".to_owned(),
            articles: Vec::new(),
        };
        app.cache.insert(url.to_owned(), feed());
        assert_eq!(app.row_label(1), "Portal");

        press(&mut app, KeyCode::Char('d')); // All feeds is not a subscription.
        assert!(app.subscription_dialog.is_none());
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Enter); // Expand Other.
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Delete);
        assert!(app.subscription_dialog.is_some());
        press(&mut app, KeyCode::Esc);
        assert_eq!(Opml::load(&path).unwrap().feed_urls(), [url; 2]);
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_row().label, "All feeds");
        assert_eq!(app.visible.len(), 3); // Other remains expanded after shifting up.
        assert!(app.folder_expanded(1));
        assert_eq!(Opml::load(&path).unwrap().feed_urls(), [url]);
        assert!(app.cache.contains_key(url));

        let (sender, results) = std::sync::mpsc::channel();
        app.refresh = Some(Refresh {
            results,
            total: 1,
            processed: 0,
            failed: 0,
        });
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_row().label, "Other");
        assert!(app.urls.is_empty());
        assert!(app.scope_urls.is_empty());
        assert!(app.cache.is_empty());
        assert!(Opml::load(&path).unwrap().feed_urls().is_empty());
        assert!(feeds::load_cache(&cache).unwrap().is_empty());

        sender.send((url.to_owned(), Ok(feed()))).unwrap();
        drop(sender);
        assert!(app.poll_feeds());
        assert!(app.cache.is_empty());
    }

    #[test]
    fn deletes_folders_and_their_contents_without_affecting_other_subscriptions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("subscriptions.opml");
        let cache_path = dir.path().join("cache.json");
        let shared = "https://example.com/shared";
        let unique = "https://example.com/unique";
        let mut opml = Opml::default();
        opml.body
            .outlines
            .push(Outline::folder("Parent".to_owned()));
        opml.children_mut(&[0])
            .extend(["Remove", "Keep", "Empty"].map(|name| Outline::folder(name.to_owned())));
        opml.children_mut(&[0, 0]).extend([
            Outline::folder("Nested".to_owned()),
            Outline::feed(unique.to_owned()),
        ]);
        opml.children_mut(&[0, 1])
            .push(Outline::folder("Collapsed".to_owned()));
        for parent in [[0, 0, 0], [0, 1, 0]] {
            opml.children_mut(&parent)
                .push(Outline::feed(shared.to_owned()));
        }
        opml.save(&path).unwrap();
        let cache = [shared, unique]
            .into_iter()
            .map(|url| {
                (
                    url.to_owned(),
                    feeds::Feed {
                        title: url.to_owned(),
                        articles: Vec::new(),
                    },
                )
            })
            .collect();
        feeds::save_cache(&cache_path, &cache).unwrap();
        let mut app = App::new(opml, path.clone(), cache_path.clone());
        app.pending_refresh
            .extend([shared.to_owned(), unique.to_owned()]);
        let select = |app: &mut App, label: &str| {
            let position = app
                .visible
                .iter()
                .position(|&index| app.row_label(index) == label)
                .unwrap();
            app.jump(position);
        };
        for label in ["Parent", "Remove", "Nested", "Keep"] {
            select(&mut app, label);
            press(&mut app, KeyCode::Enter);
        }
        select(&mut app, "Remove");
        press(&mut app, KeyCode::Delete);
        let dialog = app.subscription_dialog.as_ref().unwrap();
        assert!(dialog.action == SubscriptionAction::DeleteFolder);
        assert!(dialog.warning.is_some());
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            Opml::load(&path).unwrap().feed_urls(),
            [shared, unique, shared]
        );
        assert_eq!(app.selected_row().label, "Remove");

        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_row().label, "Parent");
        assert_eq!(app.status(), "Folder deleted");
        let labels: Vec<_> = app
            .visible
            .iter()
            .map(|&index| app.row_label(index))
            .collect();
        assert_eq!(
            labels,
            ["All feeds", "Parent", "Keep", "Collapsed", "Empty"]
        );
        assert_eq!(Opml::load(&path).unwrap().feed_urls(), [shared]);
        assert_eq!(app.pending_refresh, [shared]);
        let saved_cache = feeds::load_cache(&cache_path).unwrap();
        assert_eq!(saved_cache.len(), 1);
        assert!(saved_cache.contains_key(shared));

        select(&mut app, "Empty");
        press(&mut app, KeyCode::Delete);
        assert!(app.subscription_dialog.as_ref().unwrap().warning.is_none());
        press(&mut app, KeyCode::Enter);
        let saved = Opml::load(&path).unwrap();
        let children = &saved.body.outlines[0].children;
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].label(), "Keep");
    }

    #[test]
    fn subscriptions_only_change_after_a_successful_save_and_when_feeds_are_focused() {
        let dir = tempfile::tempdir().unwrap();
        // A directory cannot be replaced by the OPML file.
        let mut app = App::new(
            Opml::default(),
            dir.path().to_owned(),
            dir.path().join("cache.json"),
        );
        press(&mut app, KeyCode::Char('l'));
        press(&mut app, KeyCode::Char('a'));
        assert!(app.subscription_dialog.is_none());
        press(&mut app, KeyCode::Char('h'));
        press(&mut app, KeyCode::Char('a'));
        type_query(&mut app, "https://example.com/feed");
        press(&mut app, KeyCode::Enter);
        assert!(
            app.subscription_dialog
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("Could not save subscriptions")
        );
        assert!(app.opml.body.outlines.is_empty());
        assert!(app.pending_refresh.is_empty());
        assert_eq!(app.tree.len(), 1);
    }

    #[test]
    fn folder_aggregates_descendants_and_vim_keys_switch_panes() {
        let mut app = test_app();
        assert_eq!(app.article_count(), 2);
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.article_count(), 1);
        assert_eq!(
            app.selected_article().unwrap().0.title,
            "https://example.com/a"
        );
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.visible.len(), 4);
        assert_eq!(app.selected_row().label, "Folder");
        app.key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert!(app.focus == Pane::Articles);
    }

    #[test]
    fn search_filters_as_you_type_and_cancel_restores_previous_selection() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('l'));
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Char('h'));
        press(&mut app, KeyCode::Char('/'));
        assert!(app.focus == Pane::Articles);
        type_query(&mut app, "oQ");
        assert_eq!(app.search_query(), ("oQ", true));
        assert!(app.selected_article().is_none());
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.article_list.selected(), Some(1));
        assert!(app.focus == Pane::Feeds);

        press(&mut app, KeyCode::Char('/'));
        type_query(&mut app, "COM/Ax");
        assert_eq!(app.article_count(), 0);
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.article_count(), 1);
        assert_eq!(
            app.selected_article().unwrap().0.title,
            "https://example.com/a"
        );
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.search_query(), ("COM/A", false));

        press(&mut app, KeyCode::Char('/'));
        app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.article_count(), 2);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.search_query(), ("COM/A", false));
        assert_eq!(app.article_count(), 1);
    }

    #[test]
    fn negative_search_excludes_a_whole_phrase_and_can_be_cleared() {
        let mut app = test_app();
        app.cache.get_mut(&app.urls[0]).unwrap().articles[0].title =
            "Black Friday deals".to_owned();
        app.cache.get_mut(&app.urls[1]).unwrap().articles[0].title =
            "Black bears spotted on Friday".to_owned();
        app.rebuild_articles(None);

        press(&mut app, KeyCode::Char('/'));
        type_query(&mut app, "-");
        assert_eq!(app.article_count(), 2);
        assert!(!app.has_search_filter());
        type_query(&mut app, "BLACK friday");
        assert_eq!(app.article_count(), 1);
        assert_eq!(
            app.selected_article().unwrap().0.title,
            "Black bears spotted on Friday"
        );
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.article_count(), 2);
        assert_eq!(app.article_list.selected(), Some(0));

        press(&mut app, KeyCode::Char('/'));
        type_query(&mut app, "- black friday ");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.article_count(), 1);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.article_count(), 2);
    }

    #[test]
    fn search_stays_within_feed_scope_and_escape_clears_applied_filter() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('/'));
        type_query(&mut app, "COM/A");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('h'));
        press(&mut app, KeyCode::End);
        assert_eq!(app.selected_row().label, "No");
        assert_eq!(app.article_count(), 0);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.article_count(), 1);
        assert_eq!(
            app.selected_article().unwrap().0.title,
            "https://example.com/b"
        );
    }

    #[test]
    fn newspaper_dates_use_all_feeds_and_leave_the_reader_selection_intact() {
        let mut app = test_app();
        let day = app.newspaper.day.pred_opt().unwrap();
        let midnight = day.and_hms_opt(0, 0, 0).unwrap().and_utc();
        let first = app.cache.get_mut("https://example.com/a").unwrap();
        first.articles[0].date = Some(midnight);
        let mut previous = first.articles[0].clone();
        previous.date = Some(midnight - chrono::TimeDelta::seconds(1));
        first.articles.push(previous);
        let second = app.cache.get_mut("https://example.com/b").unwrap();
        second.articles[0].date = Some(midnight + chrono::TimeDelta::seconds(86_399));
        let mut undated = second.articles[0].clone();
        undated.date = None;
        second.articles.push(undated);

        assert!(app.view == View::Articles);
        press(&mut app, KeyCode::Down); // Select the folder, excluding feed b.
        press(&mut app, KeyCode::Char('/'));
        type_query(&mut app, "COM/A");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Char('2'));
        assert!(app.view == View::Newspaper);
        press(&mut app, KeyCode::Left);
        assert_eq!(app.newspaper.day, day);
        assert_eq!(
            app.newspaper_status(),
            format!("2 cached articles for {day} UTC")
        );
        press(&mut app, KeyCode::Left);
        assert_eq!(app.newspaper.day, day.pred_opt().unwrap());
        assert_eq!(
            app.newspaper_status(),
            format!("1 cached article for {} UTC", app.newspaper.day)
        );
        press(&mut app, KeyCode::Char('1'));
        assert!(app.view == View::Articles);
        assert_eq!(app.selected_row().label, "Folder");
        assert!(app.focus == Pane::Articles);
        assert_eq!(app.article_list.selected(), Some(1));
        assert_eq!(app.search_query(), ("COM/A", false));
    }

    #[test]
    fn yank_copies_the_selected_article_url_and_handles_missing_links() {
        let mut app = test_app();
        let yank = KeyCode::Char('y');
        assert!(matches!(press(&mut app, yank), KeyAction::Continue));
        assert_eq!(app.status(), "This article has no link");

        let target = "https://example.com/story?first=1&second=2";
        app.cache.get_mut("https://example.com/b").unwrap().articles[0].link =
            Some(target.to_owned());
        press(&mut app, KeyCode::Char('l'));
        press(&mut app, KeyCode::Down);
        assert!(matches!(press(&mut app, yank), KeyAction::Yank(url) if url.as_str() == target));

        press(&mut app, KeyCode::Char('/'));
        assert!(matches!(press(&mut app, yank), KeyAction::Continue));
        assert_eq!(app.search_query(), ("y", true));
        press(&mut app, KeyCode::Enter);
        assert!(matches!(press(&mut app, yank), KeyAction::Continue));
        assert_eq!(app.status(), "No article selected");
    }

    #[test]
    fn open_key_only_dispatches_valid_web_links_for_the_selected_article() {
        let mut app = test_app();
        let open = KeyCode::Char('o');
        assert!(matches!(press(&mut app, open), KeyAction::Continue));
        assert_eq!(app.status(), "This article has no link");

        let article_url = "https://example.com/a";
        app.cache.get_mut(article_url).unwrap().articles[0].link =
            Some("file:///etc/hosts".to_owned());
        assert!(matches!(press(&mut app, open), KeyAction::Continue));
        assert_eq!(app.status(), "This article has no valid HTTP(S) link");

        let target = "https://example.com/story?first=1&second=2";
        app.cache.get_mut(article_url).unwrap().articles[0].link = Some(target.to_owned());
        app.focus = Pane::Preview;
        assert!(matches!(press(&mut app, open), KeyAction::Open(url) if url.as_str() == target));
    }

    #[test]
    fn enter_in_preview_fetches_and_toggles_full_article_page() {
        let mut app = test_app();
        app.focus = Pane::Preview;

        // Missing link reports notice.
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status(), "This article has no link");

        // Private/local link is rejected cleanly.
        let feed_url = "https://example.com/a";
        app.cache.get_mut(feed_url).unwrap().articles[0].link =
            Some("http://127.0.0.1/private".to_owned());
        press(&mut app, KeyCode::Enter);
        assert!(app.status().contains("Could not fetch page:"));
        assert!(!app.is_fetching_selected_page());

        // Simulate a background page fetch completing for the selected article.
        let key = app.selected_key().unwrap();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        app.notice = None;
        app.page_fetch = Some(PageFetch {
            key: key.clone(),
            result: receiver,
        });
        assert!(app.is_fetching_selected_page());
        assert_eq!(app.status(), "Fetching article page…");
        app.preview_scroll = 12;

        // Pressing Enter while already fetching does not duplicate work.
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.status(), "Already fetching article page…");

        sender.send(Ok("# Full Story\n\nComplete text.".to_owned())).unwrap();
        assert!(app.poll_page());
        assert!(!app.is_fetching_selected_page());
        assert_eq!(app.preview_scroll, 0);
        assert_eq!(
            app.selected_article_page(),
            Some("# Full Story\n\nComplete text.")
        );

        // Pressing Enter again toggles back to RSS preview, and again returns to web content.
        press(&mut app, KeyCode::Enter);
        assert!(app.selected_article_page().is_none());
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.selected_article_page(),
            Some("# Full Story\n\nComplete text.")
        );
    }
}
