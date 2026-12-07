//! Cuts a release and reads its notes.
//!
//! ```text
//! release-tool [--root <dir>] cut <X.Y.Z> [--date <YYYY-MM-DD>]
//! release-tool [--root <dir>] notes <X.Y.Z> | --unreleased
//! release-tool [--root <dir>] check-tag <vX.Y.Z>
//! ```
//!
//! `--root` is the repository root with Cargo.toml and CHANGELOG.md (the
//! current folder by default). Run it through Cargo, from the root:
//!
//! ```text
//! cargo run -p release-tool -- cut 0.1.0
//! cargo update -w
//! ```
//!
//! - `cut` sets `[workspace.package] version` in Cargo.toml, moves the
//!   CHANGELOG's `## [Unreleased]` section into `## [X.Y.Z] - date` (today's
//!   UTC date unless `--date` says another), leaves an empty Unreleased and
//!   rewrites the compare links at the bottom (`[Unreleased]: .../compare/vX.Y.Z...HEAD`,
//!   `[X.Y.Z]: .../compare/vPREVIOUS...vX.Y.Z`, or `.../releases/tag/vX.Y.Z`
//!   for the first release). It does not touch Cargo.lock: run `cargo update
//!   -w` afterwards, then commit and tag `vX.Y.Z`. Nothing is written when
//!   anything is wrong. The CHANGELOG is rewritten with LF line endings.
//! - `notes` prints the body of a section (the release notes of a release);
//!   `--unreleased` prints the Unreleased section, which may be empty.
//! - `check-tag` succeeds only when the tag is `v` plus the workspace version
//!   and the CHANGELOG has a non-empty section for it.
//!
//! A problem is a message on stderr and exit code 1.

use clap::{Args, Parser, Subcommand};
use release_tool::{
    Date, Section, Version, body, check_tag, cut, set_workspace_version, workspace_repository,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTime;

#[derive(Parser)]
#[command(about = "Cuts a release and reads its notes")]
struct Cli {
    /// The repository root, with Cargo.toml and CHANGELOG.md.
    #[arg(long, default_value = ".", global = true)]
    root: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Bumps the workspace version and moves Unreleased into the new
    /// version's section.
    Cut {
        version: Version,
        /// The release date; today (UTC) by default.
        #[arg(long)]
        date: Option<Date>,
    },
    /// Prints the body of a CHANGELOG section.
    Notes(NotesArgs),
    /// Fails unless the tag is the workspace version and has a CHANGELOG
    /// section.
    CheckTag { tag: String },
}

#[derive(Args)]
struct NotesArgs {
    /// The version whose section to print.
    #[arg(required_unless_present = "unreleased", conflicts_with = "unreleased")]
    version: Option<Version>,
    /// Print the Unreleased section instead.
    #[arg(long)]
    unreleased: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli.root, cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("release-tool: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(root: &Path, command: Command) -> Result<(), String> {
    let cargo_toml = root.join("Cargo.toml");
    let changelog = root.join("CHANGELOG.md");
    match command {
        Command::Cut { version, date } => {
            let date = date.unwrap_or_else(|| Date::from_system_time(SystemTime::now()));
            let manifest = read(&cargo_toml)?;
            let cut_changelog = cut(
                &read(&changelog)?,
                version,
                date,
                &workspace_repository(&manifest).map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())?;
            let bumped =
                set_workspace_version(&manifest, version).map_err(|error| error.to_string())?;
            write(&cargo_toml, &bumped)?;
            write(&changelog, &cut_changelog)?;
            println!(
                "Cut {version} ({date}). Now run `cargo update -w` to bring Cargo.lock along, then commit and tag v{version}."
            );
        }
        Command::Notes(NotesArgs {
            version,
            unreleased,
        }) => {
            let section = match version {
                Some(version) if !unreleased => Section::Release(version),
                _ => Section::Unreleased,
            };
            let notes = body(&read(&changelog)?, section).map_err(|error| error.to_string())?;
            if !notes.is_empty() {
                println!("{notes}");
            }
        }
        Command::CheckTag { tag } => {
            check_tag(&tag, &read(&cargo_toml)?, &read(&changelog)?)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}
