//! The `[workspace.package]` table of the root Cargo.toml: the one place the
//! version of every crate (and so of the Tray app, the Device app and the
//! installer) is written.

use crate::{Error, Version};

/// The `version` in `[workspace.package]`.
pub fn workspace_version(cargo_toml: &str) -> Result<Version, Error> {
    let field = find_field(cargo_toml, "version")?;
    field.value.parse()
}

/// The `repository` URL in `[workspace.package]`.
pub fn workspace_repository(cargo_toml: &str) -> Result<String, Error> {
    Ok(find_field(cargo_toml, "repository")?.value.to_owned())
}

/// `cargo_toml` with the `version` in `[workspace.package]` set to
/// `version`, everything else as it was. Cargo.lock is not touched: `cargo
/// update -w` brings it along.
pub fn set_workspace_version(cargo_toml: &str, version: Version) -> Result<String, Error> {
    let field = find_field(cargo_toml, "version")?;
    let (before, after) = cargo_toml.split_at(field.line_start);
    let line_end = after.find('\n').unwrap_or(after.len());
    let (line, rest) = after.split_at(line_end);
    // What follows the closing quote of the old value (a comment, say).
    let tail = &line[field.value_end..];
    Ok(format!("{before}version = \"{version}\"{tail}{rest}"))
}

/// A `key = "value"` line of `[workspace.package]`.
struct Field<'a> {
    value: &'a str,
    /// Where the line starts in the file.
    line_start: usize,
    /// Where the line goes on after the value's closing quote, counted from
    /// the line's start.
    value_end: usize,
}

fn find_field<'a>(cargo_toml: &'a str, key: &'static str) -> Result<Field<'a>, Error> {
    let missing = Error::NoWorkspaceField(key);
    let mut in_table = false;
    let mut line_start = 0;
    for line in cargo_toml.split_inclusive('\n') {
        let text = line.trim();
        if text.starts_with('[') {
            in_table = text.trim_end() == "[workspace.package]";
        } else if in_table
            && let Some(rest) = text.strip_prefix(key)
            && let Some(rest) = rest.trim_start().strip_prefix('=')
            && let Some(rest) = rest.trim_start().strip_prefix('"')
            && let Some(length) = rest.find('"')
        {
            let value = &rest[..length];
            // `text` is `line` without the blanks at its ends, and `rest` is a
            // suffix of `text`: the closing quote's offset follows.
            let indent = line.len() - line.trim_start().len();
            let value_end = indent + text.len() - rest.len() + length + 1;
            return Ok(Field {
                value,
                line_start,
                value_end,
            });
        }
        line_start += line.len();
    }
    Err(missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOML: &str = r#"[workspace]
members = ["crates/a"]

[workspace.package]
version = "0.1.0"
edition = "2024"
repository = "https://github.com/o/r"

[workspace.dependencies]
version = "9.9.9"
"#;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn the_workspace_version_is_read() {
        assert_eq!(workspace_version(TOML).unwrap(), v("0.1.0"));
    }

    #[test]
    fn the_repository_is_read() {
        assert_eq!(
            workspace_repository(TOML).unwrap(),
            "https://github.com/o/r"
        );
    }

    #[test]
    fn only_the_workspace_package_version_changes() {
        let bumped = set_workspace_version(TOML, v("0.2.0")).unwrap();
        assert_eq!(
            bumped,
            TOML.replacen("version = \"0.1.0\"", "version = \"0.2.0\"", 1)
        );
        assert_eq!(workspace_version(&bumped).unwrap(), v("0.2.0"));
    }

    #[test]
    fn a_comment_and_odd_spacing_on_the_version_line_are_tolerated() {
        let toml = "[workspace.package]\nversion   =  \"0.1.0\"  # one place\n";
        assert_eq!(workspace_version(toml).unwrap(), v("0.1.0"));
        assert_eq!(
            set_workspace_version(toml, v("0.1.1")).unwrap(),
            "[workspace.package]\nversion = \"0.1.1\"  # one place\n"
        );
    }

    #[test]
    fn a_file_without_the_table_or_the_version_is_an_error() {
        let no_table = "[workspace]\nmembers = []\n";
        assert_eq!(
            workspace_version(no_table),
            Err(Error::NoWorkspaceField("version"))
        );
        assert_eq!(
            set_workspace_version(no_table, v("1.0.0")),
            Err(Error::NoWorkspaceField("version"))
        );
        let no_version =
            "[workspace.package]\nedition = \"2024\"\n\n[package]\nversion = \"1.0.0\"\n";
        assert_eq!(
            workspace_version(no_version),
            Err(Error::NoWorkspaceField("version"))
        );
        assert_eq!(
            workspace_repository(no_version),
            Err(Error::NoWorkspaceField("repository"))
        );
    }

    #[test]
    fn a_version_that_is_not_a_release_version_is_an_error() {
        let toml = "[workspace.package]\nversion = \"1.0.0-rc1\"\n";
        assert_eq!(
            workspace_version(toml),
            Err(Error::BadVersion("1.0.0-rc1".to_owned()))
        );
    }
}
