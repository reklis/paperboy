use crate::{
    app::{App, Pane, View},
    feeds::{self, Article},
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, HighlightSpacing, List, ListItem, Paragraph, Wrap},
};

const ACCENT: Style = Style::new().fg(Color::Cyan);
const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const ARTICLE_MARKER: &str = "› ";
const HELP_WIDE: &str = " h/l panes · j/k move · / search · o open · y yank · gg/G · ^u/^d page · Enter · r refresh · q quit";
const HELP_NARROW: &str = " / search · o open · y yank · h/l panes · j/k move\n gg/G · ^u/^d page · Enter fold/read · r refresh · q quit";
const NEWSPAPER_HELP: &str =
    " h/l edition · t today · Enter generate/update · j/k scroll · r refresh · q quit";

#[derive(Default)]
pub struct Ui {
    preview_key: Option<(u64, usize)>,
    preview: Vec<Line<'static>>,
}

impl Ui {
    pub fn draw(&mut self, frame: &mut Frame, app: &mut App) {
        let area = frame.area();
        let stacked = area.width < 72;
        let newspaper = app.view == View::Newspaper;
        let help = if newspaper { NEWSPAPER_HELP } else { HELP_WIDE };
        let footer_height = if usize::from(area.width) < Span::raw(help).width() {
            2
        } else {
            1
        };
        let [header, content, footer] = Layout::vertical([
            Constraint::Length(if newspaper { 1 } else { 2 }),
            Constraint::Min(0),
            Constraint::Length(footer_height),
        ])
        .areas(area);
        let tabs = vec![
            Span::styled(" PAPERBOY ", BOLD),
            Span::styled(
                " [1 Articles] ",
                if newspaper { DIM } else { selection(true) },
            ),
            Span::styled(
                " [2 Daily Newspaper] ",
                if newspaper { selection(true) } else { DIM },
            ),
        ];
        frame.render_widget(Line::from(tabs), header);
        if newspaper {
            draw_newspaper(frame, app, content);
            frame.render_widget(
                Paragraph::new(NEWSPAPER_HELP)
                    .style(DIM)
                    .wrap(Wrap { trim: true }),
                footer,
            );
            return;
        }
        if header.height > 1 {
            frame.render_widget(
                Line::styled(format!(" {}", feeds::one_line(&app.status())), DIM),
                Rect {
                    y: header.y + 1,
                    height: 1,
                    ..header
                },
            );
        }
        let sizes = [20, 35, 45].map(Constraint::Percentage);
        let panes = if stacked {
            Layout::vertical(sizes)
        } else {
            Layout::horizontal(sizes)
        }
        .areas(content);
        app.heights = panes.map(|pane| usize::from(pane.height.saturating_sub(2)));
        draw_feeds(frame, app, panes[0]);
        draw_articles(frame, app, panes[1]);
        self.draw_preview(frame, app, panes[2]);
        let (query, editing) = app.search_query();
        if editing || !query.is_empty() {
            draw_search(frame, footer, query, editing);
        } else {
            let help = if footer_height == 2 {
                HELP_NARROW
            } else {
                HELP_WIDE
            };
            frame.render_widget(Paragraph::new(help).style(DIM), footer);
        }
    }

    fn draw_preview(&mut self, frame: &mut Frame, app: &mut App, area: Rect) {
        let mut block = pane(" Article ", app.focus == Pane::Preview);
        let inner = block.inner(area);
        let width = inner.width as usize;
        let height = inner.height as usize;
        if width == 0 || height == 0 {
            frame.render_widget(block, area);
            return;
        }
        let key = (app.preview_revision, width);
        if self.preview_key != Some(key) {
            self.preview_key = Some(key);
            self.preview = article_text(app, width);
        }
        let max_scroll = self.preview.len().saturating_sub(height);
        app.preview_scroll = app.preview_scroll.min(max_scroll);
        let start = app.preview_scroll;
        let end = (start + height).min(self.preview.len());
        if max_scroll > 0 && width >= 16 {
            block = block.title_bottom(
                Line::from(format!(" {}/{} ", end, self.preview.len())).alignment(Alignment::Right),
            );
        }
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(Text::from(self.preview[start..end].to_vec())),
            inner,
        );
    }
}

fn draw_newspaper(frame: &mut Frame, app: &mut App, area: Rect) {
    let status = app.newspaper_status();
    let paper = &mut app.newspaper;
    let mut block = pane(format!(" {} · UTC ", paper.day), true);
    let inner = block.inner(area);
    if inner.is_empty() {
        frame.render_widget(block, area);
        return;
    }
    let width = inner.width.min(90);
    let inner = Rect {
        x: inner.x + (inner.width - width) / 2,
        width,
        ..inner
    };
    let width = usize::from(width);
    let mut status_lines = Vec::new();
    append_wrapped(&mut status_lines, &status, width, DIM);
    let [status_area, body] = Layout::vertical([
        Constraint::Length((status_lines.len() as u16).min(inner.height.saturating_sub(1))),
        Constraint::Min(0),
    ])
    .areas(inner);
    paper.height = usize::from(body.height);

    let mut lines = vec![Line::default()];
    append_wrapped(&mut lines, "THE DAILY PAPERBOY", width, BOLD);
    append_wrapped(
        &mut lines,
        &paper.day.format("%A, %B %-d, %Y").to_string(),
        width,
        DIM,
    );
    if let Some(edition) = &paper.edition {
        let page_count = edition
            .page_article_count
            .map_or_else(String::new, |count| {
                format!(" · {count} from publisher pages")
            });
        append_wrapped(
            &mut lines,
            &format!(
                "AI edition · {} articles{page_count} · {}",
                edition.article_count, edition.model
            ),
            width,
            DIM,
        );
        let mut section = None;
        for story in &edition.stories {
            if section != Some(story.section) {
                lines.push(Line::default());
                append_wrapped(
                    &mut lines,
                    story.section.label(),
                    width,
                    ACCENT.add_modifier(Modifier::BOLD),
                );
                section = Some(story.section);
            }
            lines.push(Line::default());
            append_wrapped(&mut lines, &story.headline, width, BOLD);
            append_wrapped(&mut lines, &story.summary, width, Style::default());
            append_wrapped(
                &mut lines,
                &format!("Sources: {}", story.sources.join(" · ")),
                width,
                DIM,
            );
        }
    } else {
        lines.push(Line::default());
        append_wrapped(
            &mut lines,
            "No edition yet. Press Enter to fetch this day's article pages and send extracted text (or RSS excerpts) to OpenRouter.",
            width,
            DIM,
        );
    }
    let max_scroll = lines.len().saturating_sub(paper.height);
    paper.scroll = paper.scroll.min(max_scroll);
    let end = (paper.scroll + paper.height).min(lines.len());
    if max_scroll > 0 && width >= 16 {
        block = block.title_bottom(
            Line::from(format!(" {end}/{} ", lines.len())).alignment(Alignment::Right),
        );
    }
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(Text::from(status_lines)), status_area);
    frame.render_widget(
        Paragraph::new(Text::from(
            lines.drain(paper.scroll..end).collect::<Vec<_>>(),
        )),
        body,
    );
}

fn draw_search(frame: &mut Frame, area: Rect, query: &str, editing: bool) {
    if area.is_empty() {
        return;
    }
    let hint = Span::styled(
        if editing {
            " Enter apply · Esc cancel · ^u clear "
        } else {
            " / edit search · Esc clear · o open · y yank "
        },
        DIM,
    );
    let hint_width = hint.width() as u16;
    let (prompt, hint_area) = if area.height > 1 {
        (
            Rect { height: 1, ..area },
            Rect {
                y: area.y + 1,
                height: 1,
                ..area
            },
        )
    } else {
        let prompt_width = area.width.saturating_sub(hint_width);
        (
            Rect {
                width: prompt_width,
                ..area
            },
            Rect {
                x: area.x + prompt_width,
                width: area.width - prompt_width,
                ..area
            },
        )
    };
    frame.render_widget(hint, hint_area);
    let prefix = Span::styled(" / ", ACCENT);
    let prefix_width = prefix.width() as u16;
    frame.render_widget(prefix, prompt);
    if prompt.width <= prefix_width {
        return;
    }
    let input = Rect {
        x: prompt.x + prefix_width,
        width: prompt.width - prefix_width,
        ..prompt
    };
    // Leave a column for the cursor, and keep the end of long queries visible.
    let line = Line::raw(if editing {
        format!("{query} ")
    } else {
        query.to_owned()
    });
    let columns = line.width();
    let line = if editing && columns > usize::from(input.width) {
        line.right_aligned()
    } else {
        line
    };
    frame.render_widget(line, input);
    if editing {
        let cursor = columns.saturating_sub(1).min(usize::from(input.width - 1));
        frame.set_cursor_position((input.x + cursor as u16, input.y));
    }
}

fn pane(title: impl Into<Line<'static>>, active: bool) -> Block<'static> {
    Block::default()
        .title(title)
        .title_style(if active {
            ACCENT.add_modifier(Modifier::BOLD)
        } else {
            BOLD
        })
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(if active { ACCENT } else { DIM })
}

fn selection(active: bool) -> Style {
    if active {
        ACCENT.add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::new().add_modifier(Modifier::REVERSED)
    }
}

fn draw_feeds(frame: &mut Frame, app: &mut App, area: Rect) {
    let active = app.focus == Pane::Feeds;
    let items = app.visible.iter().map(|&index| {
        let row = &app.tree[index];
        let prefix = if index == 0 {
            "◆ "
        } else if row.url.is_some() {
            "• "
        } else if app.expanded.contains(&index) {
            "▾ "
        } else {
            "▸ "
        };
        let indent = "  ".repeat(row.depth.min(usize::from(area.width / 4)));
        ListItem::new(Line::from(vec![
            Span::raw(indent),
            Span::styled(prefix, DIM),
            Span::raw(row.label.as_str()),
        ]))
    });
    let list = List::new(items)
        .block(pane(" Feeds ", active))
        .highlight_style(selection(active));
    frame.render_stateful_widget(list, area, &mut app.feed_list);
}

fn draw_articles(frame: &mut Frame, app: &mut App, area: Rect) {
    let active = app.focus == Pane::Articles;
    let count = app.article_count();
    let mut block = pane(format!(" Articles ({count}) "), active);
    app.article_heights.clear();
    if count == 0 {
        let message = if app.search_query().0.trim().is_empty() {
            "No articles in this selection."
        } else {
            "No headlines match this search."
        };
        frame.render_widget(
            Paragraph::new(message)
                .style(DIM)
                .wrap(Wrap { trim: true })
                .block(block),
            area,
        );
        return;
    }
    let inner = block.inner(area);
    let width = usize::from(inner.width).saturating_sub(Span::raw(ARTICLE_MARKER).width());
    let height = usize::from(inner.height);
    if width == 0 || height == 0 {
        frame.render_widget(block, area);
        return;
    }

    let aggregate = app.selected_row().url.is_none();
    let mut state = std::mem::take(&mut app.article_list);
    let mut heights = std::mem::take(&mut app.article_heights);
    let mut selected_overflows = false;
    let items: Vec<_> = app
        .articles()
        .enumerate()
        .map(|(index, (article, source))| {
            let mut lines = headline_lines(article, width);
            // Ratatui's List only renders items that fit as a whole. Keep an
            // oversized headline visible and let the preview show the rest.
            if lines.len() > height {
                selected_overflows |= state.selected() == Some(index);
                lines.truncate(height);
            } else if aggregate {
                let suffix = Span::styled(format!("  · {source}"), DIM);
                let last = lines.last_mut().unwrap();
                if last.width() + suffix.width() <= width {
                    last.spans.push(suffix);
                } else if lines.len() < height {
                    lines.push(Line::styled(format!("· {source}"), DIM));
                }
            }
            heights.push(lines.len());
            ListItem::new(Text::from(lines))
        })
        .collect();
    let hint = Line::from(" Enter to read ").alignment(Alignment::Right);
    if active && selected_overflows && hint.width() <= usize::from(inner.width) {
        block = block.title_bottom(hint);
    }
    let list = List::new(items)
        .block(block)
        .highlight_spacing(HighlightSpacing::Always)
        .highlight_symbol(ARTICLE_MARKER)
        .highlight_style(selection(active));
    frame.render_stateful_widget(list, area, &mut state);
    app.article_list = state;
    app.article_heights = heights;
}

fn headline_lines(article: &Article, width: usize) -> Vec<Line<'_>> {
    let date = article.date.filter(|_| width >= 27);
    let indent = date.map_or("", |_| "        ");
    let options = textwrap::Options::new(width).wrap_algorithm(textwrap::WrapAlgorithm::FirstFit);
    let mut wrapped = textwrap::wrap(&article.title, options.clone().initial_indent(indent));
    if let Some(date) = date {
        if let Some(title) = wrapped[0].strip_prefix(indent).filter(|s| !s.is_empty()) {
            let first = Line::from(vec![
                Span::styled(date.format("%b %d  ").to_string(), DIM),
                Span::raw(title.to_owned()),
            ]);
            return std::iter::once(first)
                .chain(wrapped.into_iter().skip(1).map(Line::raw))
                .collect();
        }
        // Don't spend a row on the date alone if the first word is too long.
        wrapped = textwrap::wrap(&article.title, options);
    }
    wrapped.into_iter().map(Line::raw).collect()
}

fn article_text(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some((article, source)) = app.selected_article() {
        append_wrapped(&mut lines, &article.title, width, BOLD);
        let mut byline = source.to_owned();
        if let Some(date) = article.date {
            byline.push_str(&format!(" · {}", date.format("%Y-%m-%d %H:%M UTC")));
        }
        append_wrapped(&mut lines, &byline, width, DIM);
        if let Some(link) = &article.link {
            append_wrapped(&mut lines, link, width, ACCENT);
        }
        lines.push(Line::default());
        let body: String = article
            .body
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        if body.trim().is_empty() {
            append_wrapped(
                &mut lines,
                "This feed did not include any article text.",
                width,
                DIM,
            );
        } else if article.is_html {
            match feeds::html_text(&body, width) {
                Ok(text) if !text.trim().is_empty() => {
                    append_wrapped(&mut lines, text.trim_end(), width, Style::default())
                }
                _ => append_wrapped(
                    &mut lines,
                    "No text preview available for this item.",
                    width,
                    DIM,
                ),
            }
        } else {
            append_wrapped(&mut lines, body.trim_end(), width, Style::default());
        }
    } else {
        let message = if app.search_query().0.trim().is_empty() {
            "Select a feed or folder to browse its articles."
        } else {
            "No article to preview."
        };
        append_wrapped(&mut lines, message, width, DIM);
    }
    lines
}

fn append_wrapped(lines: &mut Vec<Line<'static>>, contents: &str, width: usize, style: Style) {
    // Entities in HTML may decode into control characters after conversion.
    let contents: String = contents
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    let contents = contents.replace('\t', "    ");
    lines.extend(
        textwrap::wrap(&contents, width)
            .into_iter()
            .map(|s| Line::styled(s.into_owned(), style)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscriptions::Opml;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    fn app_with_headlines(titles: &[&str]) -> App {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://example.com/rss";
        let opml = dir.path().join("feeds.opml");
        let cache = dir.path().join("cache.json");
        std::fs::write(
            &opml,
            format!(r#"<opml><body><outline text="Test" xmlUrl="{url}"/></body></opml>"#),
        )
        .unwrap();
        feeds::save_cache(
            &cache,
            &feeds::Cache::from([(
                url.to_owned(),
                feeds::Feed {
                    title: "Test".to_owned(),
                    articles: titles
                        .iter()
                        .enumerate()
                        .map(|(index, &title)| Article {
                            id: index.to_string(),
                            title: title.to_owned(),
                            date: None,
                            link: None,
                            body: String::new(),
                            is_html: false,
                        })
                        .collect(),
                },
            )]),
        )
        .unwrap();
        let mut app = App::new(Opml::load(&opml).unwrap(), cache);
        app.focus = Pane::Articles;
        app
    }

    fn row(buffer: &Buffer, y: u16, columns: std::ops::Range<u16>) -> String {
        columns.map(|x| buffer[(x, y)].symbol()).collect()
    }

    #[test]
    fn headlines_wrap_in_both_layouts_and_after_resize() {
        let title = "A long headline needs room to wrap so readers can see the entire story title";
        let mut app = app_with_headlines(&[title, "Next story"]);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut ui = Ui::default();
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 2, 20..55).starts_with("╭ Articles (2) "));
        let lines: Vec<_> = (3..6).map(|y| row(buffer, y, 23..54)).collect();
        assert_eq!(
            lines
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            format!("{title} · Test")
        );
        assert_eq!(buffer[(21, 3)].symbol(), "›");
        assert_eq!(buffer[(21, 4)].symbol(), " ");
        assert!(buffer[(23, 5)].modifier.contains(Modifier::REVERSED));

        terminal.backend_mut().resize(60, 30);
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 7, 0..60).starts_with("╭ Articles (2) "));
        assert_eq!(app.article_heights, [2, 1]);
        assert_eq!(app.article_list.selected(), Some(0));
        assert!(row(buffer, 9, 3..59).contains("entire story title"));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(row(terminal.backend().buffer(), 10, 1..59).starts_with("› Next story"));
    }

    #[test]
    fn search_prompt_shows_query_and_empty_results() {
        let mut app = app_with_headlines(&["Winter weather", "Local news"]);
        let mut terminal = Terminal::new(TestBackend::new(60, 30)).unwrap();
        let mut ui = Ui::default();
        for c in "/雪".chars() {
            app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 28, 0..60).starts_with(" / 雪"));
        assert!(row(buffer, 29, 0..60).contains("Esc cancel"));
        assert!(row(buffer, 8, 1..59).contains("No headlines match this search."));

        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(row(terminal.backend().buffer(), 29, 0..60).contains("Esc clear"));
    }

    #[test]
    fn fullscreen_layout_renders_past_65_536_cells() {
        let mut app = app_with_headlines(&["RSS headline"]);
        let mut terminal = Terminal::new(TestBackend::new(548, 156)).unwrap();
        let mut ui = Ui::default();
        terminal.draw(|frame| ui.draw(frame, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 0, 0..80).contains("PAPERBOY"));
        assert!(row(buffer, 155, 0..548).contains("q quit"));
    }

    #[test]
    fn newspaper_renders_separate_from_the_article_tab() {
        use crate::newspaper::{Edition, Section, Story};

        let mut app = app_with_headlines(&["RSS headline"]);
        let mut terminal = Terminal::new(TestBackend::new(70, 20)).unwrap();
        let mut ui = Ui::default();
        let press =
            |app: &mut App, key| app.key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        press(&mut app, '2');
        app.newspaper.edition = Some(Edition {
            model: "test-model".to_owned(),
            article_count: 1,
            page_article_count: Some(1),
            stories: vec![Story {
                section: Section::Culture,
                headline: "The library opens a reading room".to_owned(),
                summary: "The new room is open to the public.".to_owned(),
                sources: vec!["Test Gazette".to_owned()],
            }],
        });
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        let screen = (0..20)
            .map(|y| row(buffer, y, 0..70))
            .collect::<Vec<_>>()
            .join("\n");
        for label in [
            "[2 Daily Newspaper]",
            "THE DAILY PAPERBOY",
            "1 from publisher pages",
            "Culture",
            "The library opens a reading room",
            "Sources: Test Gazette",
        ] {
            assert!(screen.contains(label));
        }
        assert!(!screen.contains("RSS headline"));

        press(&mut app, '1');
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!((0..20).any(|y| row(buffer, y, 0..70).contains("RSS headline")));
    }

    #[test]
    fn dated_headlines_wrap_by_terminal_columns() {
        let title = "速報 ".to_owned() + &"界".repeat(24);
        let mut article = Article {
            id: "test".to_owned(),
            title,
            date: chrono::DateTime::from_timestamp(0, 0),
            link: None,
            body: String::new(),
            is_html: false,
        };
        let lines = headline_lines(&article, 31);
        assert_eq!(lines[0].spans[0].content, "Jan 01  ");
        assert!(lines.iter().all(|line| line.width() <= 31));
        assert_eq!(
            lines
                .iter()
                .map(|line| line.to_string().matches('界').count())
                .sum::<usize>(),
            24,
        );
        article.title = "a".repeat(42);
        let lines = headline_lines(&article, 31);
        assert_eq!(lines[0].to_string(), "a".repeat(31));
    }

    #[test]
    fn page_keys_count_wrapped_rows_and_oversized_headlines_stay_visible() {
        let title = "A headline that takes two rows in this window";
        let oversized = "very long headline ".repeat(40);
        let mut app = app_with_headlines(&[title, title, title, title, &oversized]);
        let mut terminal = Terminal::new(TestBackend::new(100, 8)).unwrap();
        let mut ui = Ui::default();
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert_eq!(app.article_heights, [2, 2, 2, 2, 3]);
        app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert_eq!(app.article_list.selected(), Some(1));
        app.key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
        assert_eq!(app.article_list.selected(), Some(0));

        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 3, 21..54).starts_with("› very long headline"));
        assert!(row(buffer, 6, 20..55).contains("Enter to read"));
    }
}
