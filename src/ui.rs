use crate::{
    app::{App, KeyAction, Pane, SubscriptionAction, SubscriptionDialog, View},
    feeds::{self, Article},
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, BorderType, Borders, Clear, HighlightSpacing, List, ListItem, Paragraph, Wrap,
    },
};

const ACCENT: Style = Style::new().fg(Color::Cyan);
const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const ARTICLE_MARKER: &str = "› ";
const HELP_WIDE: &str = " h/l panes · j/k move · / search · # tags · T tag · o/y open/yank · ^u/^d page · r refresh · q quit";
const HELP_NARROW: &str = " / search · # tags · T tag · o/y open/yank · h/l panes\n j/k move · gg/G · ^u/^d page · Enter · r refresh · q quit";
const FEEDS_HELP: &str = " a add feed · f new folder · d delete · Enter fold · j/k move · # tags · T tag · r refresh · q quit";
const TAGS_HELP: &str = " j/k browse · Enter filter · l articles · h feeds · T tag · q quit";
const PREVIEW_HELP: &str = " Enter fetch/toggle page · j/k scroll · gg/G · ^u/^d page · / search · T tag · o open · y yank · h prev pane · q quit";
const NEWSPAPER_HELP: &str = " h/l edition · t today · Enter generate/update · j/k scroll · click story to open · r refresh · q quit";

#[derive(Default)]
pub struct Ui {
    preview_key: Option<(u64, usize)>,
    preview: Vec<Line<'static>>,
    newspaper_stories: Vec<(Rect, usize)>,
}

impl Ui {
    pub fn mouse(&self, app: &mut App, event: MouseEvent) -> Option<KeyAction> {
        if app.view != View::Newspaper || event.kind != MouseEventKind::Down(MouseButton::Left) {
            return None;
        }
        let position = Position::new(event.column, event.row);
        let (_, index) = self
            .newspaper_stories
            .iter()
            .find(|(area, _)| area.contains(position))?;
        Some(app.open_newspaper_story(*index))
    }

    pub fn draw(&mut self, frame: &mut Frame, app: &mut App) {
        self.newspaper_stories.clear();
        let area = frame.area();
        let stacked = area.width < 72;
        let newspaper = app.view == View::Newspaper;
        let feeds_active = app.focus == Pane::Feeds;
        let tags_active = app.focus == Pane::Tags;
        let preview_active = app.focus == Pane::Preview;
        let help = if newspaper {
            NEWSPAPER_HELP
        } else if feeds_active {
            FEEDS_HELP
        } else if tags_active {
            TAGS_HELP
        } else if preview_active {
            PREVIEW_HELP
        } else {
            HELP_WIDE
        };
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
            draw_newspaper(frame, app, content, &mut self.newspaper_stories);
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
        let [sidebar, articles, preview] = if stacked {
            Layout::vertical(sizes)
        } else {
            Layout::horizontal(sizes)
        }
        .areas(content);
        let [feeds, tags] = sidebar_panes(sidebar, stacked, tags_active);
        app.heights =
            [feeds, tags, articles, preview].map(|pane| usize::from(pane.height.saturating_sub(2)));
        if !feeds.is_empty() {
            draw_feeds(frame, app, feeds);
        }
        app.tag_heights.clear();
        if !tags.is_empty() {
            draw_tags(frame, app, tags);
        }
        draw_articles(frame, app, articles);
        self.draw_preview(frame, app, preview);
        let (query, editing) = app.search_query();
        if editing || !query.is_empty() {
            draw_search(frame, footer, query, editing, tags_active);
        } else if app.focus != Pane::Articles {
            frame.render_widget(
                Paragraph::new(help).style(DIM).wrap(Wrap { trim: true }),
                footer,
            );
        } else {
            let help = if footer_height == 2 {
                HELP_NARROW
            } else {
                HELP_WIDE
            };
            frame.render_widget(Paragraph::new(help).style(DIM), footer);
        }
        if let Some(dialog) = &app.subscription_dialog {
            draw_subscription_dialog(frame, dialog);
        }
    }

    fn draw_preview(&mut self, frame: &mut Frame, app: &mut App, area: Rect) {
        let title = if app.is_fetching_selected_page() {
            " Article · loading… "
        } else if app.selected_article_page().is_some() {
            " Article · web "
        } else {
            " Article "
        };
        let mut block = pane(title, app.focus == Pane::Preview);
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

fn draw_newspaper(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    story_hits: &mut Vec<(Rect, usize)>,
) {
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
    let mut story_rows = Vec::new();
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
        for (index, story) in edition.stories.iter().enumerate() {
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
            let start = lines.len();
            let style = if story.web_url().is_some() {
                ACCENT.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                BOLD
            };
            append_wrapped(&mut lines, &story.headline, width, style);
            append_wrapped(&mut lines, &story.summary, width, Style::default());
            append_wrapped(
                &mut lines,
                &format!("Sources: {}", story.sources.join(" · ")),
                width,
                DIM,
            );
            story_rows.push((index, start..lines.len()));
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
    // Use the same wrapped rows and clipped viewport as the rendered paragraph.
    for (index, rows) in story_rows {
        let top = rows.start.max(paper.scroll);
        let bottom = rows.end.min(end);
        if top < bottom {
            story_hits.push((
                Rect {
                    y: body.y + (top - paper.scroll) as u16,
                    height: (bottom - top) as u16,
                    ..body
                },
                index,
            ));
        }
    }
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

fn draw_search(frame: &mut Frame, area: Rect, query: &str, editing: bool, tags_active: bool) {
    if area.is_empty() {
        return;
    }
    let hint = Span::styled(
        if editing {
            " #tag · -exclude · Enter apply · Esc cancel · ^u clear "
        } else if tags_active {
            " j/k browse · Enter filter · Esc clear "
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
    draw_input(frame, prompt, " / ", query, editing);
}

fn draw_subscription_dialog(frame: &mut Frame, dialog: &SubscriptionDialog) {
    let screen = frame.area();
    let width = screen.width.min(68);
    let height = screen.height.min(7);
    let area = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    );
    let (title, prefix, hint) = match dialog.action {
        SubscriptionAction::AddFeed => (
            " Add feed ",
            " Feed URL: ",
            " Enter add · Esc cancel · ^u clear",
        ),
        SubscriptionAction::NewFolder => (
            " New folder ",
            " Folder name: ",
            " Enter create · Esc cancel · ^u clear",
        ),
        SubscriptionAction::Unsubscribe => (" Unsubscribe ", "", " Enter unsubscribe · Esc cancel"),
        SubscriptionAction::DeleteFolder => (" Delete folder ", "", " Enter delete · Esc cancel"),
    };
    let block = pane(title, true);
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return;
    }
    let context = if dialog.action.is_removal() {
        format!(" {}", feeds::one_line(&dialog.context))
    } else {
        format!(" In: {}", feeds::one_line(&dialog.context))
    };
    let line = |offset| Rect {
        y: inner.y + offset,
        height: 1,
        ..inner
    };
    frame.render_widget(Line::styled(context, DIM), line(0));
    if inner.height > 1 {
        if let Some(warning) = dialog.warning {
            frame.render_widget(Line::styled(format!(" {warning}"), BOLD), line(1));
        } else if !prefix.is_empty() {
            draw_input(frame, line(1), prefix, &dialog.input, true);
        }
    }
    if inner.height > 2 {
        frame.render_widget(Line::styled(hint, DIM), line(inner.height - 1));
    }
    if let Some(error) = &dialog.error
        && inner.height > 3
    {
        frame.render_widget(
            Paragraph::new(format!(" {}", feeds::one_line(error)))
                .style(Style::new().fg(Color::Red))
                .wrap(Wrap { trim: true }),
            Rect {
                height: inner.height - 3,
                ..line(2)
            },
        );
    }
}

fn draw_input(frame: &mut Frame, prompt: Rect, prefix: &str, value: &str, editing: bool) {
    let prefix = Span::styled(prefix, ACCENT);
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
    // Leave a column for the cursor, and keep the end of long inputs visible.
    let line = Line::raw(if editing {
        format!("{value} ")
    } else {
        value.to_owned()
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

fn sidebar_panes(area: Rect, stacked: bool, tags_active: bool) -> [Rect; 2] {
    if stacked && area.width >= 28 && area.height >= 3 {
        Layout::horizontal([Constraint::Percentage(50), Constraint::Fill(1)]).areas(area)
    } else if !stacked && area.height >= 6 {
        let feed_height = ((u32::from(area.height) * 3 / 5) as u16).clamp(3, area.height - 3);
        Layout::vertical([Constraint::Length(feed_height), Constraint::Fill(1)]).areas(area)
    } else if tags_active {
        [Rect::default(), area]
    } else {
        [area, Rect::default()]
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
        } else if app.folder_expanded(index) {
            "▾ "
        } else {
            "▸ "
        };
        let indent = "  ".repeat(row.depth.min(usize::from(area.width / 4)));
        ListItem::new(Line::from(vec![
            Span::raw(indent),
            Span::styled(prefix, DIM),
            Span::raw(feeds::one_line(app.row_label(index))),
        ]))
    });
    let list = List::new(items)
        .block(pane(" Feeds [a/f/d] ", active))
        .highlight_style(selection(active));
    frame.render_stateful_widget(list, area, &mut app.feed_list);
}

fn draw_tags(frame: &mut Frame, app: &mut App, area: Rect) {
    let active = app.focus == Pane::Tags;
    let block = pane(" Tags [#] ", active);
    if app.tags.is_empty() {
        frame.render_widget(Paragraph::new("No tags yet").style(DIM).block(block), area);
        return;
    }

    let inner = block.inner(area);
    if inner.is_empty() {
        frame.render_widget(block, area);
        return;
    }
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    let included = app.included_tag();
    let mut heights = Vec::with_capacity(app.tags.len());
    let items: Vec<_> = app
        .tags
        .iter()
        .map(|tag| {
            let applied = included.is_some_and(|name| name.eq_ignore_ascii_case(&tag.name));
            let marker = if applied { "✓ " } else { "" };
            let style = if applied { ACCENT } else { Style::default() };
            let label = format!("{marker}#{}  {}", feeds::one_line(&tag.name), tag.count);
            let options = textwrap::Options::new(width)
                .wrap_algorithm(textwrap::WrapAlgorithm::FirstFit)
                .word_splitter(textwrap::WordSplitter::NoHyphenation);
            let lines: Vec<_> = textwrap::wrap(&label, options)
                .into_iter()
                .take(height)
                .map(|line| Line::styled(line.into_owned(), style))
                .collect();
            heights.push(lines.len());
            ListItem::new(Text::from(lines))
        })
        .collect();
    app.tag_heights = heights;
    let list = List::new(items)
        .block(block)
        .highlight_style(selection(active));
    frame.render_stateful_widget(list, area, &mut app.tag_list);
}

fn draw_articles(frame: &mut Frame, app: &mut App, area: Rect) {
    let active = app.focus == Pane::Articles;
    let count = app.article_count();
    let mut block = pane(format!(" Articles ({count}) "), active);
    app.article_heights.clear();
    if count == 0 {
        let message = if app.has_search_filter() {
            "No articles match this search."
        } else {
            "No articles in this selection."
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
    if let Some(selected) = state.selected() {
        *state.offset_mut() = centered_article_offset(&heights, selected, height);
    }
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

fn centered_article_offset(heights: &[usize], selected: usize, viewport: usize) -> usize {
    // Center the whole highlight by terminal rows, snapping to an item boundary.
    let spare = viewport - heights[selected];
    let mut offset = selected;
    let mut above = 0;
    while offset > 0 {
        let previous = heights[offset - 1];
        if (2 * (above + previous)).abs_diff(spare) >= (2 * above).abs_diff(spare) {
            break;
        }
        above += previous;
        offset -= 1;
    }

    // Near the end, keep as much of the final page visible as fits.
    let mut last_offset = heights.len();
    let mut remaining = viewport;
    while last_offset > 0 && heights[last_offset - 1] <= remaining {
        last_offset -= 1;
        remaining -= heights[last_offset];
    }
    offset.min(last_offset)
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
        if let Some(tags) = &article.tags
            && !tags.is_empty()
        {
            append_wrapped(&mut lines, &format!("#{}", tags.join(" #")), width, ACCENT);
        }
        if let Some(link) = &article.link {
            append_wrapped(&mut lines, link, width, ACCENT);
        }
        lines.push(Line::default());
        if let Some(markdown) = app.selected_article_page() {
            append_markdown(&mut lines, markdown, width);
        } else {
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
        }
    } else {
        let message = if app.has_search_filter() {
            "No article to preview."
        } else {
            "Select a feed or folder to browse its articles."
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

fn append_markdown(lines: &mut Vec<Line<'static>>, markdown: &str, width: usize) {
    let contents: String = markdown
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    let contents = contents.replace('\t', "    ");
    let mut in_code_block = false;
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block {
            let code_width = width.saturating_sub(2).max(1);
            for wrapped in textwrap::wrap(raw_line, code_width) {
                lines.push(Line::from(vec![
                    Span::styled("│ ", DIM),
                    Span::styled(wrapped.into_owned(), DIM),
                ]));
            }
            continue;
        }
        if trimmed.is_empty() {
            lines.push(Line::default());
            continue;
        }
        if is_horizontal_rule(trimmed) {
            lines.push(Line::styled("─".repeat(width.min(40)), DIM));
            continue;
        }
        if let Some((level, heading)) = parse_heading(trimmed) {
            let style = if level <= 2 {
                ACCENT.add_modifier(Modifier::BOLD)
            } else {
                BOLD
            };
            append_wrapped(lines, heading, width, style);
            continue;
        }
        if let Some(quote) = trimmed.strip_prefix('>') {
            let quote = quote.trim_start();
            let quote_width = width.saturating_sub(2).max(1);
            for wrapped in textwrap::wrap(quote, quote_width) {
                lines.push(Line::from(vec![
                    Span::styled("│ ", DIM),
                    Span::styled(wrapped.into_owned(), DIM),
                ]));
            }
            continue;
        }
        if let Some((prefix, body)) = parse_list_item(raw_line) {
            let indent = " ".repeat(Span::raw(prefix.as_str()).width().min(width.saturating_sub(1)));
            let options = textwrap::Options::new(width)
                .initial_indent(&prefix)
                .subsequent_indent(&indent);
            lines.extend(
                textwrap::wrap(body, options)
                    .into_iter()
                    .map(|s| Line::raw(s.into_owned())),
            );
            continue;
        }
        append_wrapped(lines, raw_line, width, Style::default());
    }
}

fn is_horizontal_rule(line: &str) -> bool {
    let mut chars = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && chars.clone().count() >= 2 && chars.all(|c| c == first)
}

fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = line[level..].strip_prefix(' ')?;
    let rest = rest.trim().trim_end_matches('#').trim_end();
    (!rest.is_empty()).then_some((level, rest))
}

fn parse_list_item(line: &str) -> Option<(String, &str)> {
    let indent_len = line.len() - line.trim_start_matches(' ').len();
    let indent = &line[..indent_len.min(8)];
    let rest = &line[indent_len..];
    for marker in ["- ", "* ", "+ "] {
        if let Some(body) = rest.strip_prefix(marker) {
            return Some((format!("{indent}• "), body.trim_start()));
        }
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(after) = rest[digits..].strip_prefix(". ")
    {
        return Some((format!("{indent}{}. ", &rest[..digits]), after.trim_start()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscriptions::Opml;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    fn app_with_headlines(titles: &[&str]) -> App {
        app_with_tagged_headlines(titles, &[])
    }

    fn app_with_tagged_headlines(titles: &[&str], tags: &[&str]) -> App {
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
                            tags: (!tags.is_empty())
                                .then(|| tags.iter().map(|tag| (*tag).to_owned()).collect()),
                        })
                        .collect(),
                },
            )]),
        )
        .unwrap();
        let mut app = App::new(Opml::load(&opml).unwrap(), opml, cache);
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
    fn article_navigation_centers_wrapped_highlights_and_stops_at_list_edges() {
        let wrapped = "A headline that takes two rows in this window";
        let titles = [
            "Story 0", wrapped, "Story 2", wrapped, "Story 4", wrapped, "Story 6", wrapped,
            "Story 8", wrapped, "Story 10", wrapped,
        ];
        let mut app = app_with_headlines(&titles);
        let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
        let mut ui = Ui::default();
        let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert_eq!(app.article_list.offset(), 0);

        for _ in 0..6 {
            press(&mut app, KeyCode::Char('j'));
            terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        }
        let buffer = terminal.backend().buffer();
        assert_eq!(app.article_list.selected(), Some(6));
        assert!(row(buffer, 3, 23..54).starts_with("Story 4"));
        assert!(row(buffer, 6, 21..54).starts_with("› Story 6"));
        assert!(row(buffer, 9, 23..54).starts_with("Story 8"));

        press(&mut app, KeyCode::Char('k'));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 6, 21..54).starts_with("› A headline"));
        assert!(row(buffer, 8, 23..54).starts_with("Story 6"));

        press(&mut app, KeyCode::Char('j'));
        terminal.backend_mut().resize(100, 10);
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(row(terminal.backend().buffer(), 5, 21..54).starts_with("› Story 6"));

        terminal.backend_mut().resize(100, 12);
        press(&mut app, KeyCode::Char('G'));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert_eq!(app.article_list.selected(), Some(titles.len() - 1));
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 3, 23..54).starts_with("Story 8"));
        assert!(row(buffer, 7, 21..54).starts_with("› A headline"));
    }

    #[test]
    fn feeds_pane_advertises_actions_and_renders_subscription_dialogs() {
        let mut app = app_with_headlines(&["Local news"]);
        let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
        let mut ui = Ui::default();
        let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
        let screen = |terminal: &Terminal<TestBackend>| {
            (0..24)
                .map(|y| row(terminal.backend().buffer(), y, 0..60))
                .collect::<Vec<_>>()
                .join("\n")
        };
        press(&mut app, KeyCode::Char('h'));
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("a add feed · f new folder · d delete"));
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Enter);
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let content = screen(&terminal);
        for text in [
            "Add feed",
            "In: All feeds",
            "Feed URL:",
            "Enter a valid HTTP(S) feed URL",
            "Esc cancel",
        ] {
            assert!(content.contains(text), "missing {text}");
        }
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Delete);
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let content = screen(&terminal);
        assert!(content.contains("Test (https://example.com/rss)"));
        assert!(content.contains("Enter unsubscribe · Esc cancel"));
    }

    #[test]
    fn confirms_that_deleting_a_folder_removes_its_contents() {
        use crate::subscriptions::Outline;

        let dir = tempfile::tempdir().unwrap();
        let mut opml = Opml::default();
        let mut folder = Outline::folder("News".to_owned());
        folder
            .children
            .push(Outline::feed("https://example.com/rss".to_owned()));
        opml.body.outlines.push(folder);
        let mut app = App::new(
            opml,
            dir.path().join("subscriptions.opml"),
            dir.path().join("cache.json"),
        );
        let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
        let mut ui = Ui::default();
        for code in [KeyCode::Down, KeyCode::Delete] {
            app.key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        let dialog = (8..15)
            .map(|y| row(buffer, y, 0..60))
            .collect::<Vec<_>>()
            .join("\n");
        for text in [
            "Delete folder",
            "News",
            "Also removes all feeds and subfolders inside.",
            "Enter delete · Esc cancel",
        ] {
            assert!(dialog.contains(text), "missing {text}");
        }
    }

    #[test]
    fn tag_browser_renders_below_feeds_and_shows_the_applied_tag() {
        let mut app = app_with_tagged_headlines(
            &["City bus service", "New night routes"],
            &["transportation"],
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        let mut ui = Ui::default();
        for key in [KeyCode::Char('#'), KeyCode::Enter] {
            app.key(KeyEvent::new(key, KeyModifiers::NONE));
        }
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 2, 0..24).contains("Feeds [a/f/d]"));
        let tag_y = (3..23)
            .find(|&y| row(buffer, y, 0..24).contains("Tags [#]"))
            .unwrap();
        assert!(row(buffer, tag_y + 1, 0..24).contains("✓ #transportation  2"));
        assert!(row(buffer, 23, 0..120).contains("/ #transportation"));

        terminal.backend_mut().resize(80, 24);
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(
            app.tag_heights[0] > 1,
            "long tags should wrap to stay readable"
        );

        terminal.backend_mut().resize(60, 24);
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!(row(buffer, 2, 0..30).contains("Feeds [a/f/d]"));
        assert!(row(buffer, 2, 30..60).contains("Tags [#]"));
        assert!(row(buffer, 3, 30..60).contains("#transportation"));
    }

    #[test]
    fn preview_shows_searchable_hashtags() {
        let app = app_with_tagged_headlines(
            &["Night bus service expands"],
            &["transportation", "government"],
        );
        let text: Vec<_> = article_text(&app, 60).iter().map(Line::to_string).collect();
        assert!(
            text.iter()
                .any(|line| line == "#transportation #government")
        );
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
        assert!(row(buffer, 29, 0..60).contains("#tag · -exclude"));
        assert!(row(buffer, 29, 0..60).contains("Esc cancel"));
        assert!(row(buffer, 8, 1..59).contains("No articles match this search."));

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
    fn newspaper_clicks_follow_visible_stories_without_affecting_articles() {
        use crate::newspaper::{Edition, Section, Story};

        let mut app = app_with_headlines(&["RSS headline"]);
        let mut terminal = Terminal::new(TestBackend::new(70, 20)).unwrap();
        let mut ui = Ui::default();
        let press =
            |app: &mut App, key| app.key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        press(&mut app, '2');
        app.newspaper.edition = Some(Edition {
            model: "test-model".to_owned(),
            article_count: 2,
            page_article_count: Some(1),
            stories: vec![
                Story {
                    section: Section::Culture,
                    headline: "The library opens a reading room".to_owned(),
                    summary: "The new room is open to the public. ".repeat(6),
                    sources: vec!["Test Gazette".to_owned()],
                    link: Some("https://example.com/library".to_owned()),
                },
                Story {
                    section: Section::Culture,
                    headline: "Museum adds a new exhibit".to_owned(),
                    summary: "The gallery will be open every weekend.".to_owned(),
                    sources: vec!["Test Gazette".to_owned()],
                    link: Some("https://example.com/museum".to_owned()),
                },
            ],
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

        let mouse = |column, row, kind| MouseEvent {
            column,
            row,
            kind,
            modifiers: KeyModifiers::NONE,
        };
        let left = MouseEventKind::Down(MouseButton::Left);
        let headline = (0..20)
            .find(|&y| row(buffer, y, 0..70).contains("The library opens"))
            .unwrap();
        assert!(matches!(
            ui.mouse(&mut app, mouse(2, headline, left)),
            Some(KeyAction::Open(url)) if url.as_str() == "https://example.com/library"
        ));
        assert!(ui.mouse(&mut app, mouse(2, 0, left)).is_none());
        assert!(
            ui.mouse(
                &mut app,
                mouse(2, headline, MouseEventKind::Up(MouseButton::Left))
            )
            .is_none()
        );

        terminal.backend_mut().resize(120, 10);
        press(&mut app, 'G');
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(app.newspaper.scroll > 0);
        let gallery = (0..10)
            .find(|&y| row(terminal.backend().buffer(), y, 0..120).contains("The gallery"))
            .unwrap();
        assert!(ui.mouse(&mut app, mouse(2, gallery, left)).is_none());
        assert!(matches!(
            ui.mouse(&mut app, mouse(16, gallery, left)),
            Some(KeyAction::Open(url)) if url.as_str() == "https://example.com/museum"
        ));

        app.newspaper.edition.as_mut().unwrap().stories[1].link = None;
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        assert!(matches!(
            ui.mouse(&mut app, mouse(16, gallery, left)),
            Some(KeyAction::Continue)
        ));
        assert!(app.newspaper_status().contains("No valid article link"));

        press(&mut app, '1');
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        assert!((0..10).any(|y| row(buffer, y, 0..120).contains("RSS headline")));
        assert!(ui.mouse(&mut app, mouse(16, gallery, left)).is_none());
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
            tags: None,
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

    #[test]
    fn preview_renders_markdown_and_advertises_page_fetch_hint() {
        let mut app = app_with_headlines(&["Story"]);
        app.focus = Pane::Preview;
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        let mut ui = Ui::default();
        terminal.draw(|f| ui.draw(f, &mut app)).unwrap();
        let screen = |terminal: &Terminal<TestBackend>| {
            (0..20)
                .map(|y| row(terminal.backend().buffer(), y, 0..100))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(screen(&terminal).contains("Enter fetch/toggle page"));

        let mut lines = Vec::new();
        append_markdown(
            &mut lines,
            "# Heading\n\n> Quoted line\n\n- Bullet item\n\n```\nlet x = 1;\n```\n\n---",
            40,
        );
        let rendered: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert!(rendered.iter().any(|l| l == "Heading"));
        assert!(rendered.iter().any(|l| l == "│ Quoted line"));
        assert!(rendered.iter().any(|l| l == "• Bullet item"));
        assert!(rendered.iter().any(|l| l == "│ let x = 1;"));
        assert!(rendered.iter().any(|l| l.starts_with("───")));
    }
}
