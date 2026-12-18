mod app;
mod article_page;
mod feeds;
mod newspaper;
mod openrouter;
mod subscriptions;
mod tagging;
mod ui;

use anyhow::{Context, Result, ensure};
use app::{App, KeyAction, View};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use clap::{Parser, Subcommand};
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind,
    },
    execute,
};
use ratatui::DefaultTerminal;
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use subscriptions::Opml;

#[derive(Parser)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    /// Start with cached articles instead of refreshing feeds on launch.
    #[arg(long)]
    no_refresh: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Import an OPML file, preserving the folder tree.
    Import {
        file: PathBuf,
        /// Replace existing subscriptions.
        #[arg(long)]
        replace: bool,
    },
    /// Export the current subscriptions and folders as OPML.
    Export { file: PathBuf },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let subscriptions = config_dir()?.join("subscriptions.opml");
    match cli.command {
        Some(Command::Import { file, replace }) => {
            ensure!(
                replace || !subscriptions.try_exists()?,
                "subscriptions already exist; use --replace to overwrite them"
            );
            let opml = Opml::load(&file)?;
            opml.save(&subscriptions)?;
            println!(
                "Imported {} subscriptions into {}",
                opml.feed_urls().len(),
                subscriptions.display()
            );
        }
        Some(Command::Export { file }) => {
            let opml = load_subscriptions(&subscriptions)?;
            opml.save(&file)?;
            println!(
                "Exported {} subscriptions to {}",
                opml.feed_urls().len(),
                file.display()
            );
        }
        None => {
            ensure!(
                io::stdin().is_terminal() && io::stdout().is_terminal(),
                "the reader needs an interactive terminal; use --help for other commands"
            );
            let cache = cache_dir()?.join("articles.json");
            let mut app = App::new(load_subscriptions(&subscriptions)?, subscriptions, cache);
            if !cli.no_refresh {
                app.refresh();
            }
            let result = ratatui::try_init().and_then(|mut terminal| run(&mut terminal, &mut app));
            let restore = ratatui::try_restore();
            result.context("run reader")?;
            restore.context("restore terminal")?;
            app.poll_feeds();
            app.collect_tag_results();
            app.flush_cache().context("save article cache")?;
        }
    }
    Ok(())
}

fn load_subscriptions(path: &Path) -> Result<Opml> {
    if path.try_exists()? {
        Opml::load(path)
    } else {
        Ok(Opml::default())
    }
}

fn config_dir() -> Result<PathBuf> {
    paperboy_dir("XDG_CONFIG_HOME", ".config", "APPDATA")
}

fn cache_dir() -> Result<PathBuf> {
    paperboy_dir("XDG_CACHE_HOME", ".cache", "LOCALAPPDATA")
}

fn paperboy_dir(xdg_env: &str, home_subdir: &str, windows_env: &str) -> Result<PathBuf> {
    if let Some(path) = absolute_env_path(xdg_env) {
        return Ok(path.join("paperboy"));
    }
    let base = if cfg!(windows) {
        absolute_env_path(windows_env)
            .with_context(|| format!("{windows_env} is not set to an absolute path"))?
    } else {
        absolute_env_path("HOME")
            .context("HOME is not set to an absolute path")?
            .join(home_subdir)
    };
    Ok(base.join("paperboy"))
}

fn absolute_env_path(variable: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

#[derive(Default)]
struct MouseCapture(bool);

impl MouseCapture {
    fn set(&mut self, enabled: bool) -> io::Result<()> {
        if enabled && !self.0 {
            self.0 = true;
            execute!(io::stdout(), EnableMouseCapture)?;
        } else if !enabled && self.0 {
            execute!(io::stdout(), DisableMouseCapture)?;
            self.0 = false;
        }
        Ok(())
    }
}

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

struct PasteMode;

impl Drop for PasteMode {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
    }
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    // Older Windows consoles don't support bracketed paste.
    let _paste = execute!(io::stdout(), EnableBracketedPaste)
        .ok()
        .map(|()| PasteMode);
    let mut ui = ui::Ui::default();
    let mut mouse = MouseCapture::default();
    // Keep ownership of the clipboard while running, as required by X11 and Wayland.
    let mut clipboard = None;
    let mut redraw = true;
    loop {
        redraw |= app.poll_feeds();
        redraw |= app.poll_page();
        redraw |= app.poll_tags();
        redraw |= app.newspaper.poll();
        if redraw {
            mouse.set(app.view == View::Newspaper)?;
            terminal.draw(|frame| ui.draw(frame, app))?;
            redraw = false;
        }
        if event::poll(Duration::from_millis(100))? {
            let action = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => Some(app.key(key)),
                Event::Mouse(event) => ui.mouse(app, event),
                Event::Paste(text) => Some(app.paste(&text)),
                Event::Resize(..) => {
                    redraw = true;
                    None
                }
                _ => None,
            };
            let Some(action) = action else { continue };
            match action {
                KeyAction::Quit => return Ok(()),
                KeyAction::Continue => {}
                KeyAction::Open(url) => match open::that_detached(url.as_str()) {
                    Ok(()) => app.set_notice("Sent article link to your default browser"),
                    Err(err) => app.set_notice(format!("Could not open browser: {err}")),
                },
                KeyAction::Yank(url) => {
                    match yank_url(&mut clipboard, terminal.backend_mut(), url.as_str()) {
                        Ok(notice) => app.set_notice(notice),
                        Err(err) => app.set_notice(format!("Could not copy URL: {err}")),
                    }
                }
            }
            redraw = true;
        }
    }
}

fn yank_url(
    clipboard: &mut Option<arboard::Clipboard>,
    output: &mut impl Write,
    url: &str,
) -> io::Result<&'static str> {
    if clipboard.is_none() {
        *clipboard = arboard::Clipboard::new().ok();
    }
    if let Some(clipboard) = clipboard
        && clipboard.set_text(url).is_ok()
    {
        return Ok("Copied article URL to clipboard");
    }
    // OSC 52 lets a compatible terminal handle the clipboard, including over SSH.
    write!(output, "\x1b]52;c;{}\x07", BASE64_STANDARD.encode(url))?;
    output.flush()?;
    Ok("Sent article URL to terminal clipboard (OSC 52)")
}
