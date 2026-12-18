# Paperboy

Paperboy is a terminal RSS and Atom reader built in Rust with Ratatui. The left pane is your subscription tree, the middle pane lists articles from the selected feed or folder, and the right pane shows the selected article. Folders include articles from their subfolders, and **All feeds** shows everything. On narrow terminals the panes stack vertically.

## Install a prebuilt binary

Download an archive from the [latest GitHub release](https://github.com/reklis/paperboy/releases/latest). You don't need Rust or Cargo.

| System | Archive |
| --- | --- |
| Linux, 64-bit Intel or AMD | `paperboy-linux-x86_64.tar.gz` |
| Linux, ARM64 | `paperboy-linux-arm64.tar.gz` |
| macOS, Apple silicon | `paperboy-macos-arm64.tar.gz` |
| macOS, Intel | `paperboy-macos-x86_64.tar.gz` |
| Windows, 64-bit Intel or AMD | `paperboy-windows-x86_64.zip` |

### Linux and macOS

Extract the archive and install the executable. For example, on 64-bit Intel/AMD Linux:

```sh
tar -xzf paperboy-linux-x86_64.tar.gz
mkdir -p "$HOME/.local/bin"
install -m 755 paperboy-linux-x86_64/paperboy "$HOME/.local/bin/paperboy"
"$HOME/.local/bin/paperboy" --version
```

Make sure `$HOME/.local/bin` is on your `PATH`, then start Paperboy. If you already have an OPML file, you can import it first:

```sh
paperboy import path/to/subscriptions.opml
paperboy
```

### Windows

In PowerShell or Windows Terminal, open the folder where you downloaded the ZIP and run:

```powershell
Expand-Archive .\paperboy-windows-x86_64.zip -DestinationPath .
Set-Location .\paperboy-windows-x86_64
.\paperboy.exe --version
.\paperboy.exe import 'C:\path\to\subscriptions.opml'
.\paperboy.exe
```

You can move `paperboy.exe` to a folder on your user `PATH` to run it from anywhere.

The release also includes `SHA256SUMS` and `paperboy-source.tar.gz` (the corresponding source with vendored dependencies).

An OpenRouter key is only needed for the Daily Newspaper and AI headline tagging, not to read RSS or Atom feeds or search saved tags.

## Run from this checkout

```sh
cargo run --locked -- import path/to/subscriptions.opml
cargo run --locked
```

The import step is optional: you can start with `cargo run --locked` and [add feeds in the app](#subscriptions). Paperboy shows cached articles immediately and refreshes feeds in the background. Use `cargo run --locked -- --no-refresh` to browse without contacting feeds on startup. The preview shows the content the feed provides, which may be a summary rather than the full article.

To install the `paperboy` command locally, run `cargo install --path . --locked`.

## Daily Newspaper

Press `2` to open **Daily Newspaper** or `1` to return to **Articles**, the default tab. The newspaper starts on today (UTC). Use `h` / `l` or ← / → to step through dates with cached articles or saved editions, and `t` to return to today.

Once the feeds finish refreshing, press `Enter` to generate or update the selected day's edition. It considers dated articles across **all** subscriptions in the current cache, regardless of your selected feed or search filter. Busy days are processed in batches, then a final pass across the whole edition combines coverage of the same event into one story. Scroll the issue with `j` / `k`, arrow keys, or page keys. The digest is AI-generated; the source names under each story tell you which feeds it drew from. Left-click a story to open its first cited article in your default browser. Older saved editions don't contain links; press `Enter` to update them if their articles are still cached.

When you generate an edition, Paperboy fetches linked publisher pages and extracts the main article text. If a page is unavailable or doesn't yield usable text, Paperboy falls back to the RSS excerpt (or just the headline). It doesn't run JavaScript or bypass paywalls. The edition shows how many articles used publisher text. Feed names, headlines, and up to 4,000 characters of extracted text per article are sent to OpenRouter only when you request generation. The **Articles** tab still shows the original RSS preview.

For desktop launchers, put `OPENROUTER_API_KEY=your-key` in `.env` in the [config folder](#config-and-cache-locations). On Linux and macOS, keep the file private with `chmod 600` on that file. The working directory is not used for configuration.

The default model is the low-cost, paid `openai/gpt-6-luna`. Generation uses your OpenRouter credits. To use a different model that supports JSON responses, set `PAPERBOY_NEWSPAPER_MODEL` in the same file. Environment variables override the file for both settings.

Editions are saved in the `newspaper` subfolder of the [cache folder](#config-and-cache-locations) and can be reread without an API call even after those articles leave the feed cache. New editions can only use articles still in the cache; undated articles are excluded.

## AI headline tags

To automatically tag headlines after each feed refresh, put these settings in `.env` in the [config folder](#config-and-cache-locations), or set them as environment variables:

```dotenv
OPENROUTER_API_KEY=your-key
PAPERBOY_AUTO_TAG=true
```

Tagging runs in the background across all subscriptions. Only headlines and temporary numeric IDs are sent to OpenRouter, not article text, links, or feed names. The first run can tag your existing cache; later refreshes only send headlines that haven't been tagged yet or whose title has changed. Requests use your OpenRouter credits. The default model is `openai/gpt-4.1-mini`; set `PAPERBOY_TAG_MODEL` to use a different OpenRouter model that supports JSON responses. Environment variables override `.env`.

Automatic tagging is off unless `PAPERBOY_AUTO_TAG=true`, and `--no-refresh` doesn't start it on launch. To tag on demand, press `T` in the Articles tab. This processes untagged headlines in the selected feed or folder (or **All feeds**), regardless of the search filter. If a batch fails, earlier results are kept; press `T` or refresh again with automatic tagging enabled to retry the remaining headlines.

Each headline gets up to two tags from a fixed set of broad topics such as `technology`, `health`, `sports`, and `transportation`. Existing tags outside this topic list are removed from the cache on startup. If a headline loses all its tags, press `T` or refresh with automatic tagging enabled to classify it again.

The **Tags** pane below **Feeds** lists tags for the selected feed or folder, from most articles to fewest, with alphabetical ties. On narrow terminals it sits beside **Feeds**. Press `#` to focus it, use `j` / `k` to browse, and press `Enter` to filter the headlines by the highlighted tag. Press `l` to move to the filtered headlines or `Esc` to clear the filter. Choose **All feeds** to browse tags across subscriptions.

Tags also appear in the article preview and are stored with the cached articles. To type a tag directly, press `/` and enter `#transportation`. This finds articles with that exact tag, even if their titles don't contain the word. Use `-#transportation` to exclude that tag. Tag matching ignores case.

## Article tab keys

| Key | Action |
| --- | --- |
| `h` / `l`, ← / → | Focus the previous / next pane |
| `Tab` / `Shift+Tab` | Cycle focus |
| `j` / `k`, ↓ / ↑ | Move the selection or scroll the article; the headline list keeps the highlight near the middle when possible |
| `gg` / `G` | Jump to the top / bottom |
| `Ctrl+u` / `Ctrl+d` | Move half a page (`PageUp` / `PageDown` for a full page) |
| `Enter` / `Space` in Feeds or Tags | Expand or collapse the selected folder, or filter by the selected tag |
| `#` | Focus the Tags pane |
| `Enter` in the article list | Focus the preview |
| `Enter` in the article pane | Fetch and render the article's web page as Markdown (press again to toggle back to the RSS preview) |
| `/` | Search headlines or use `#tag` to filter by tag in the current feed or folder |
| `T` | Generate tags for untagged headlines in the current feed or folder |
| `Enter` / `Esc` while searching | Keep the filter / cancel editing |
| `Esc` after applying a search | Clear the filter |
| `o` | Open the selected article in your default web browser |
| `y` | Copy the selected article’s URL to the clipboard |
| `r` | Refresh feeds |
| `q`, `Ctrl+c` | Quit |

Without `#`, search filters headlines as you type, ignoring case. Start the query with `-` to hide headlines containing the phrase: press `/`, type `-black friday`, and press `Enter`. Select **All feeds** to filter across subscriptions. Press `/` again to edit the current filter, or `Ctrl+u` while typing to clear the query.

If no desktop clipboard is available, `y` sends the URL to the terminal clipboard via OSC 52. This works over SSH if the terminal (and multiplexer, if used) allows it.

## Subscriptions

In the **Articles** tab, move focus to the **Feeds** pane with `h` or ←. Then use:

| Key | Action |
| --- | --- |
| `a` | Add a feed. Enter a direct HTTP(S) RSS or Atom URL; Paperboy fetches it in the background. |
| `f` | Create a folder. Enter its name and press `Enter`. |
| `d` or `Delete` | Remove the selected feed or folder. Press `Enter` to confirm. |

Deleting a folder also removes the feeds and subfolders inside it. Copies of a feed subscribed elsewhere are kept. To add a feed or folder at the top level, select **All feeds**. Select a folder to add inside it, or select a feed to add beside it. Press `Esc` to cancel any prompt. Changes are saved immediately and included in OPML exports.

```sh
paperboy export backup.opml
paperboy import --replace updated.opml
```

Import preserves the OPML folder tree. It requires `--replace` to overwrite an existing subscription list. Export writes to the specified path.

## Config and cache locations

| System | Default config folder | Default cache folder |
| --- | --- | --- |
| Linux and macOS | `~/.config/paperboy` | `~/.cache/paperboy` |
| Windows | `%APPDATA%\paperboy` | `%LOCALAPPDATA%\paperboy` |

An absolute `XDG_CONFIG_HOME` or `XDG_CACHE_HOME` overrides the respective base folder on any platform; Paperboy appends `paperboy`. The config folder holds `subscriptions.opml` and the optional `.env`; the cache folder holds `articles.json` and saved newspaper editions.

Run `cargo test --locked` to check OPML round-tripping, feed parsing, folder navigation, and tag filtering and persistence.

## License

Paperboy is licensed under the [GNU General Public License, version 3 only](LICENSE) (`GPL-3.0-only`).
