use std::{fs, process::Command};

#[test]
fn imports_and_exports_from_the_platform_config_directory() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let input = base.join("input.opml");
    let output = base.join("output.opml");
    let feed_url = "https://example.com/news.xml";
    fs::write(
        &input,
        format!(
            r#"<opml version="2.0"><body><outline text="News" type="rss" xmlUrl="{feed_url}"/></body></opml>"#
        ),
    )
    .unwrap();

    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_paperboy"));
        command.env_remove("XDG_CONFIG_HOME");
        if cfg!(windows) {
            command.env_remove("HOME").env("APPDATA", base);
        } else {
            command.env("HOME", base);
        }
        command
    };
    let config = if cfg!(windows) {
        base.join("paperboy")
    } else {
        base.join(".config").join("paperboy")
    };

    for (subcommand, path) in [("import", &input), ("export", &output)] {
        let result = command().arg(subcommand).arg(path).output().unwrap();
        assert!(
            result.status.success(),
            "{subcommand} failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    assert!(config.join("subscriptions.opml").is_file());
    assert!(fs::read_to_string(output).unwrap().contains(feed_url));
}
