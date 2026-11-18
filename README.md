# Paperboy

Paperboy is a terminal RSS and Atom reader built in Rust with Ratatui. The left pane is your subscription tree, the middle pane lists articles from the selected feed or folder, and the right pane shows the selected article. Folders include articles from their subfolders, and **All feeds** shows everything. On narrow terminals the panes stack vertically.

## Run from this checkout

```sh
cargo run --locked -- import path/to/subscriptions.opml
cargo run --locked
```

If subscriptions are already imported, just run `cargo run --locked`. Paperboy shows cached articles immediately and refreshes feeds in the background. Use `cargo run --locked -- --no-refresh` to browse without contacting feeds on startup. The preview shows the content the feed provides, which may be a summary rather than the full article.

To install the `paperboy` command locally, run `cargo install --path . --locked`.

## Keys

| Key | Action |
| --- | --- |
| `h` / `l`, ← / → | Focus the previous / next pane |
| `Tab` / `Shift+Tab` | Cycle focus |
| `j` / `k`, ↓ / ↑ | Move the selection or scroll the article |
| `gg` / `G` | Jump to the top / bottom |
| `Ctrl+u` / `Ctrl+d` | Move half a page (`PageUp` / `PageDown` for a full page) |
| `Enter` / `Space` | Expand or collapse the selected folder |
| `Enter` in the article list | Focus the preview |
| `/` | Search headlines in the current feed or folder |
| `Enter` / `Esc` while searching | Keep the filter / cancel editing |
| `Esc` after applying a search | Clear the filter |
| `o` | Open the selected article in your default web browser |
| `y` | Copy the selected article’s URL to the clipboard |
| `r` | Refresh feeds |
| `q`, `Ctrl+c` | Quit |

Search filters headlines as you type, ignoring case. Select **All feeds** to search across subscriptions. Press `/` again to edit the current filter, or `Ctrl+u` while typing to clear the query.

If no desktop clipboard is available, `y` sends the URL to the terminal clipboard via OSC 52. This works over SSH if the terminal (and multiplexer, if used) allows it.

## Subscriptions

```sh
paperboy export backup.opml
paperboy import --replace updated.opml
```

Import preserves the OPML folder tree. It requires `--replace` to overwrite an existing subscription list. Export writes to the specified path. Subscriptions live in `$XDG_CONFIG_HOME/paperboy/subscriptions.opml` (default: `~/.config/paperboy/subscriptions.opml`), and the local article cache lives in `$XDG_CACHE_HOME/paperboy/articles.json` (default: `~/.cache/paperboy/articles.json`).

Run `cargo test --locked` to check OPML round-tripping, feed parsing, and folder navigation.
