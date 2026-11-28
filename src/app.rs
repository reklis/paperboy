use crate::{
    feeds::{self, Article, Cache, FeedResult},
    newspaper::Newspaper,
    subscriptions::{Opml, Outline},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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
    pub label: String,
    pub depth: usize,
    pub url: Option<String>,
    end: usize,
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
    pub expanded: HashSet<usize>,
    pub feed_list: ListState,
    pub article_list: ListState,
    pub preview_scroll: usize,
    pub preview_revision: u64,
    pub heights: [usize; 3],
    pub article_heights: Vec<usize>,
    urls: Vec<String>,
    scope_urls: HashSet<String>,
    articles: Vec<(String, usize)>,
    cache: Cache,
    cache_path: PathBuf,
    cache_dirty: bool,
    errors: HashMap<String, String>,
    refresh: Option<Receiver<FeedResult>>,
    processed: usize,
    status: String,
    notice: Option<String>,
    search: String,
    search_input: Option<SearchInput>,
    awaiting_g: bool,
}

impl App {
    pub fn new(opml: Opml, cache_path: PathBuf) -> Self {
        let mut urls: Vec<String> = opml.feed_urls().into_iter().map(str::to_owned).collect();
        urls.sort_unstable();
        urls.dedup();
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
        let mut tree = vec![TreeRow {
            label: "All feeds".to_owned(),
            depth: 0,
            url: None,
            end: 0,
        }];
        for outline in &opml.body.outlines {
            add_row(&mut tree, outline, 0);
        }
        tree[0].end = tree.len();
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
            scope_urls: urls.iter().cloned().collect(),
            urls,
            articles: Vec::new(),
            cache,
            cache_path,
            cache_dirty: false,
            errors: HashMap::new(),
            refresh: None,
            processed: 0,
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
        match feeds::refresh(self.urls.clone()) {
            Ok(receiver) => {
                self.errors.clear();
                self.processed = 0;
                self.refresh = Some(receiver);
            }
            Err(err) => self.status = format!("Could not start refresh: {err}"),
        }
    }

    pub fn poll_feeds(&mut self) -> bool {
        let Some(receiver) = &self.refresh else {
            return false;
        };
        let previous = self.processed;
        let mut rebuild = false;
        let mut done = false;
        let selection = self.selected_key();
        loop {
            match receiver.try_recv() {
                Ok((url, result)) => {
                    self.processed += 1;
                    match result {
                        Ok(feed) => {
                            rebuild |= self.scope_urls.contains(&url);
                            self.cache.insert(url, feed);
                            self.cache_dirty = true;
                        }
                        Err(err) => {
                            self.errors.insert(url, err.to_string());
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        if rebuild {
            self.rebuild_articles(selection);
        }
        if done {
            self.refresh = None;
            self.status = format!(
                "{} of {} feeds updated",
                self.processed - self.errors.len(),
                self.urls.len()
            );
            if self.processed != self.urls.len() {
                self.status.push_str(" · refresh interrupted");
            } else if !self.errors.is_empty() {
                self.status
                    .push_str(&format!(" · {} failed", self.errors.len()));
            }
            if self.flush_cache().is_err() {
                self.status.push_str(" · could not save article cache");
            }
        }
        done || previous != self.processed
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
        } else if self.refresh.is_some() {
            format!("Refreshing feeds {}/{}", self.processed, self.urls.len())
        } else if self.urls.is_empty() {
            "No subscriptions · run paperboy import <file.opml>".to_owned()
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
            index = if index == 0 || self.expanded.contains(&index) || row.url.is_some() {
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
        if !self.expanded.remove(&index) {
            self.expanded.insert(index);
        }
        self.rebuild_tree();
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
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == Pane::Feeds => {
                self.toggle_folder()
            }
            KeyCode::Enter if self.focus == Pane::Articles => self.focus = Pane::Preview,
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

fn add_row(rows: &mut Vec<TreeRow>, outline: &Outline, depth: usize) {
    let index = rows.len();
    rows.push(TreeRow {
        label: feeds::one_line(outline.label()),
        depth,
        url: outline.feed_url().map(str::to_owned),
        end: 0,
    });
    for child in &outline.children {
        add_row(rows, child, depth + 1);
    }
    rows[index].end = rows.len();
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
        let mut app = App::new(Opml::load(&path).unwrap(), dir.path().join("cache.json"));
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
}
