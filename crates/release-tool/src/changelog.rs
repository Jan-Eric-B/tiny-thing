//! The CHANGELOG (Keep a Changelog 1.1.0): moving Unreleased into a version's
//! section and reading a section's body.

use crate::{Date, Error, Version};

/// A section of the CHANGELOG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Unreleased,
    Release(Version),
}

impl Section {
    /// The section's name in its heading and in an error message.
    fn label(self) -> String {
        match self {
            Self::Unreleased => "Unreleased".to_owned(),
            Self::Release(version) => version.to_string(),
        }
    }
}

/// The CHANGELOG cut into lines: where its section headings are and where
/// the link definitions at the bottom start.
struct Layout<'a> {
    lines: Vec<&'a str>,
    /// The index and label of each `## [label]` heading, in file order.
    headings: Vec<(usize, &'a str)>,
    /// The first line of the link definitions (`[label]: url`) at the end of
    /// the file; the number of lines when there are none.
    links: usize,
}

impl<'a> Layout<'a> {
    fn new(changelog: &'a str) -> Self {
        let lines: Vec<&str> = changelog.lines().collect();
        let headings = lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| Some((index, heading_label(line)?)))
            .collect();
        let mut links = lines.len();
        let mut first_link = lines.len();
        while links > 0
            && (lines[links - 1].trim().is_empty() || link_label(lines[links - 1]).is_some())
        {
            links -= 1;
            if link_label(lines[links]).is_some() {
                first_link = links;
            }
        }
        Self {
            lines,
            headings,
            links: first_link,
        }
    }

    /// The line index of the heading of `label`, and the index one past the
    /// section's last line.
    fn section(&self, label: &str) -> Option<(usize, usize)> {
        let position = self
            .headings
            .iter()
            .position(|&(_, found)| found == label)?;
        let (heading, _) = self.headings[position];
        let end = self
            .headings
            .get(position + 1)
            .map_or(self.links, |&(next, _)| next)
            .min(self.links);
        Some((heading, end))
    }

    /// `lines[from..to]` without the blank lines at both ends.
    fn trimmed(&self, from: usize, to: usize) -> &[&'a str] {
        let mut lines = &self.lines[from..to.max(from)];
        while let [first, rest @ ..] = lines {
            if !first.trim().is_empty() {
                break;
            }
            lines = rest;
        }
        while let [rest @ .., last] = lines {
            if !last.trim().is_empty() {
                break;
            }
            lines = rest;
        }
        lines
    }

    /// The newest version that has a section.
    fn latest_release(&self) -> Option<Version> {
        self.headings
            .iter()
            .filter_map(|&(_, label)| label.parse::<Version>().ok())
            .max()
    }
}

/// The label of a `## [label]` or `## [label] - date` heading.
fn heading_label(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("## [")?;
    Some(&rest[..rest.find(']')?])
}

/// The label of a link definition, `[label]: url`.
fn link_label(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let end = rest.find("]: ")?;
    Some(&rest[..end])
}

/// `changelog` after cutting `version`: Unreleased becomes the section
/// `## [version] - date` and an empty Unreleased is left above it, and the
/// compare links at the bottom follow (`repository` is the repository's URL).
/// The version must be newer than every release in the CHANGELOG.
pub fn cut(
    changelog: &str,
    version: Version,
    date: Date,
    repository: &str,
) -> Result<String, Error> {
    let layout = Layout::new(changelog);
    let (unreleased, end) = layout
        .section("Unreleased")
        .ok_or_else(|| Error::NoSection("Unreleased".to_owned()))?;
    let entries = layout.trimmed(unreleased + 1, end);
    if entries.is_empty() {
        return Err(Error::EmptyUnreleased);
    }
    let latest = layout.latest_release();
    if let Some(latest) = latest.filter(|&latest| latest >= version) {
        return Err(Error::NotNewer { version, latest });
    }

    let repository = repository.trim_end_matches('/');
    let mut out: Vec<String> = layout.lines[..unreleased]
        .iter()
        .map(|&line| line.to_owned())
        .collect();
    out.extend([
        "## [Unreleased]".to_owned(),
        String::new(),
        format!("## [{version}] - {date}"),
        String::new(),
    ]);
    out.extend(entries.iter().map(|&line| line.to_owned()));
    let older = layout.trimmed(end, layout.links);
    if !older.is_empty() {
        out.push(String::new());
        out.extend(older.iter().map(|&line| line.to_owned()));
    }
    out.push(String::new());
    out.push(format!(
        "[Unreleased]: {repository}/compare/v{version}...HEAD"
    ));
    out.push(match latest {
        Some(latest) => format!("[{version}]: {repository}/compare/v{latest}...v{version}"),
        None => format!("[{version}]: {repository}/releases/tag/v{version}"),
    });
    let new_label = version.to_string();
    out.extend(
        layout.lines[layout.links..]
            .iter()
            .filter(|line| {
                link_label(line).is_some_and(|label| label != "Unreleased" && label != new_label)
            })
            .map(|&line| line.to_owned()),
    );
    Ok(out.join(
        "
",
    ) + "
")
}

/// The body of `section`: everything between its heading and the next one,
/// without the blank lines around it. An empty Unreleased gives an empty
/// body; a release without a section or with an empty one is an error.
pub fn body(changelog: &str, section: Section) -> Result<String, Error> {
    let layout = Layout::new(changelog);
    let label = section.label();
    let (heading, end) = layout
        .section(&label)
        .ok_or_else(|| Error::NoSection(label.clone()))?;
    let body = layout.trimmed(heading + 1, end).join(
        "
",
    );
    if body.is_empty() && section != Section::Unreleased {
        return Err(Error::EmptySection(label));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = "https://example.test/o/r";

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn date() -> Date {
        "2026-12-07".parse().unwrap()
    }

    const HEAD: &str = "# Changelog\n\nAll notable changes.\n\n";

    /// A changelog before the first release.
    fn first() -> String {
        format!(
            "{HEAD}## [Unreleased]\n\n### Added\n\n- A thing.\n- Another thing.\n\n### Fixed\n\n- A bug.\n\n[Unreleased]: {REPO}/commits/main\n"
        )
    }

    /// A changelog after 0.1.0 and 0.2.0, with new entries.
    fn later() -> String {
        format!(
            "{HEAD}## [Unreleased]\n\n### Changed\n\n- Something.\n\n## [0.2.0] - 2026-11-01\n\n### Added\n\n- Two.\n\n## [0.1.0] - 2026-10-01\n\n- One.\n\n[Unreleased]: {REPO}/compare/v0.2.0...HEAD\n[0.2.0]: {REPO}/compare/v0.1.0...v0.2.0\n[0.1.0]: {REPO}/releases/tag/v0.1.0\n"
        )
    }

    #[test]
    fn cutting_the_first_release_moves_unreleased_into_its_section() {
        let cut = cut(&first(), v("0.1.0"), date(), REPO).unwrap();
        assert_eq!(
            cut,
            format!(
                "{HEAD}## [Unreleased]\n\n## [0.1.0] - 2026-12-07\n\n### Added\n\n- A thing.\n- Another thing.\n\n### Fixed\n\n- A bug.\n\n[Unreleased]: {REPO}/compare/v0.1.0...HEAD\n[0.1.0]: {REPO}/releases/tag/v0.1.0\n"
            )
        );
    }

    #[test]
    fn cutting_a_later_release_links_to_the_previous_one() {
        let cut = cut(&later(), v("0.3.0"), date(), REPO).unwrap();
        assert_eq!(
            cut,
            format!(
                "{HEAD}## [Unreleased]\n\n## [0.3.0] - 2026-12-07\n\n### Changed\n\n- Something.\n\n## [0.2.0] - 2026-11-01\n\n### Added\n\n- Two.\n\n## [0.1.0] - 2026-10-01\n\n- One.\n\n[Unreleased]: {REPO}/compare/v0.3.0...HEAD\n[0.3.0]: {REPO}/compare/v0.2.0...v0.3.0\n[0.2.0]: {REPO}/compare/v0.1.0...v0.2.0\n[0.1.0]: {REPO}/releases/tag/v0.1.0\n"
            )
        );
    }

    #[test]
    fn a_changelog_without_links_gets_them() {
        let changelog = format!("{HEAD}## [Unreleased]\n\n- A thing.\n");
        let cut = cut(&changelog, v("1.0.0"), date(), REPO).unwrap();
        assert_eq!(
            cut,
            format!(
                "{HEAD}## [Unreleased]\n\n## [1.0.0] - 2026-12-07\n\n- A thing.\n\n[Unreleased]: {REPO}/compare/v1.0.0...HEAD\n[1.0.0]: {REPO}/releases/tag/v1.0.0\n"
            )
        );
    }

    #[test]
    fn a_cut_changelog_can_be_cut_again() {
        let once = cut(&first(), v("0.1.0"), date(), REPO).unwrap();
        let with_entry = once.replacen("## [Unreleased]\n\n", "## [Unreleased]\n\n- New.\n\n", 1);
        let twice = cut(&with_entry, v("0.1.1"), date(), REPO).unwrap();
        assert!(twice.contains("## [0.1.1] - 2026-12-07\n\n- New.\n\n## [0.1.0]"));
        assert!(twice.contains(&format!(
            "[Unreleased]: {REPO}/compare/v0.1.1...HEAD\n[0.1.1]: {REPO}/compare/v0.1.0...v0.1.1\n[0.1.0]: {REPO}/releases/tag/v0.1.0\n"
        )));
    }

    #[test]
    fn nothing_to_release_is_an_error() {
        let changelog = format!("{HEAD}## [Unreleased]\n\n\n## [0.1.0] - 2026-10-01\n\n- One.\n");
        assert_eq!(
            cut(&changelog, v("0.2.0"), date(), REPO),
            Err(Error::EmptyUnreleased)
        );
    }

    #[test]
    fn a_changelog_without_unreleased_cannot_be_cut() {
        let changelog = format!("{HEAD}## [0.1.0] - 2026-10-01\n\n- One.\n");
        assert_eq!(
            cut(&changelog, v("0.2.0"), date(), REPO),
            Err(Error::NoSection("Unreleased".to_owned()))
        );
    }

    #[test]
    fn a_version_that_already_has_a_section_is_refused() {
        assert_eq!(
            cut(&later(), v("0.2.0"), date(), REPO),
            Err(Error::NotNewer {
                version: v("0.2.0"),
                latest: v("0.2.0")
            })
        );
    }

    #[test]
    fn an_older_version_than_the_latest_release_is_refused() {
        assert_eq!(
            cut(&later(), v("0.1.5"), date(), REPO),
            Err(Error::NotNewer {
                version: v("0.1.5"),
                latest: v("0.2.0")
            })
        );
    }

    #[test]
    fn the_body_of_a_release_is_its_section_without_the_blank_lines_around_it() {
        assert_eq!(
            body(&later(), Section::Release(v("0.2.0"))).unwrap(),
            "### Added\n\n- Two."
        );
        assert_eq!(
            body(&later(), Section::Release(v("0.1.0"))).unwrap(),
            "- One."
        );
    }

    #[test]
    fn the_last_section_ends_before_the_links() {
        assert_eq!(
            body(&first(), Section::Unreleased).unwrap(),
            "### Added\n\n- A thing.\n- Another thing.\n\n### Fixed\n\n- A bug."
        );
    }

    #[test]
    fn the_last_section_of_a_changelog_without_links_runs_to_its_end() {
        let changelog = format!("{HEAD}## [Unreleased]\n\n## [0.1.0] - 2026-10-01\n\n- One.\n\n");
        assert_eq!(
            body(&changelog, Section::Release(v("0.1.0"))).unwrap(),
            "- One."
        );
    }

    #[test]
    fn an_empty_unreleased_has_an_empty_body() {
        let changelog = format!("{HEAD}## [Unreleased]\n\n## [0.1.0] - 2026-10-01\n\n- One.\n");
        assert_eq!(body(&changelog, Section::Unreleased).unwrap(), "");
    }

    #[test]
    fn a_release_without_a_section_is_an_error() {
        assert_eq!(
            body(&later(), Section::Release(v("0.9.0"))),
            Err(Error::NoSection("0.9.0".to_owned()))
        );
    }

    #[test]
    fn a_release_with_an_empty_section_is_an_error() {
        let changelog = format!(
            "{HEAD}## [Unreleased]\n\n## [0.1.0] - 2026-10-01\n\n## [0.0.9] - 2026-09-01\n\n- Old.\n"
        );
        assert_eq!(
            body(&changelog, Section::Release(v("0.1.0"))),
            Err(Error::EmptySection("0.1.0".to_owned()))
        );
    }
}
