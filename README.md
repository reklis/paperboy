# Paperboy

Paperboy is a terminal RSS and Atom reader built in Rust with Ratatui. The left pane is your subscription tree, the middle pane lists articles from the selected feed or folder, and the right pane shows the selected article. Folders include articles from their subfolders, and **All feeds** shows everything. On narrow terminals the panes stack vertically.

## Run from this checkout

```sh
cargo run --locked -- import path/to/subscriptions.opml
cargo run --locked
```

If subscriptions are already imported, just run `cargo run --locked`. Paperboy shows cached articles immediately and refreshes feeds in the background. Use `cargo run --locked -- --no-refresh` to browse without contacting feeds on startup. The preview shows the content the feed provides, which may be a summary rather than the full article.

To install the `paperboy` command locally, run `cargo install --path . --locked`.

## Daily Newspaper

Press `2` to open **Daily Newspaper** or `1` to return to **Articles**, the default tab. The newspaper starts on today (UTC). Use `h` / `l` or ← / → to step through dates with cached articles or saved editions, and `t` to return to today.

Once the feeds finish refreshing, press `Enter` to generate or update the selected day's edition. It considers dated articles across **all** subscriptions in the current cache, regardless of your selected feed or search filter. Busy days are processed in batches, then a final pass across the whole edition combines coverage of the same event into one story. Scroll the issue with `j` / `k`, arrow keys, or page keys. The digest is AI-generated; the source names under each story tell you which feeds it drew from.

Generation sends RSS feed names, headlines, and short excerpts to OpenRouter only when you request it. Set `OPENROUTER_API_KEY` in your environment or in a `.env` file in the directory you launch Paperboy from. The default is the low-cost `google/gemini-2.5-flash-lite`. Override it with `PAPERBOY_NEWSPAPER_MODEL` in the environment or `.env` (for example, `PAPERBOY_NEWSPAPER_MODEL=openrouter/free` for the rate-limited free router).

Editions are saved to `$XDG_CACHE_HOME/paperboy/newspaper/` (default: `~/.cache/paperboy/newspaper/`) and can be reread without an API call even after those articles leave the feed cache. New editions can only use articles still in the cache; undated articles are excluded.

## Article tab keys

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
