//! Cuts a release and reads its notes.
//!
//! ```text
//! release-tool [--root <dir>] cut <X.Y.Z> [--date <YYYY-MM-DD>]
//! release-tool [--root <dir>] notes <X.Y.Z> | --unreleased
//! release-tool [--root <dir>] check-tag <vX.Y.Z>
//! release-tool [--root <dir>] check-updater-key
//! gh release view <vX.Y.Z> --json assets | release-tool check-release-assets <vX.Y.Z>
//! release-tool [--root <dir>] check-updater-signature [--version <X.Y.Z>] <file> <file.sig>
//! ```
//!
//! `--root` is the repository root with Cargo.toml, CHANGELOG.md and
//! `os/meta-tinything/conf/distro/tinything.conf` (the current folder by
//! default). Run it through Cargo, from the root:
//!
//! ```text
//! cargo run -p release-tool -- cut 0.1.0
//! cargo update -w
//! ```
//!
//! - `cut` sets `[workspace.package] version` in Cargo.toml and
//!   `DISTRO_VERSION` in tinything.conf (the OS version the Device reports,
//!   which must follow the workspace version), moves the CHANGELOG's
//!   `## [Unreleased]` section into `## [X.Y.Z] - date` (today's UTC date
//!   unless `--date` says another), leaves an empty Unreleased and rewrites
//!   the compare links at the bottom (`[Unreleased]: .../compare/vX.Y.Z...HEAD`,
//!   `[X.Y.Z]: .../compare/vPREVIOUS...vX.Y.Z`, or `.../releases/tag/vX.Y.Z`
//!   for the first release). It does not touch Cargo.lock: run `cargo update
//!   -w` afterwards, then commit and tag `vX.Y.Z`. The CHANGELOG is rewritten
//!   with LF line endings.
//!
//!   Nothing is written when the input is wrong. The three files are first
//!   written to `<name>.tmp` files and only then renamed into place, so a
//!   failure while writing leaves every file as it was. A rename that fails
//!   (a read-only or locked file) can still leave the files renamed before it
//!   changed; the message names the file that failed.
//! - `notes` prints the body of a section (the release notes of a release);
//!   `--unreleased` prints the Unreleased section, which may be empty.
//! - `check-tag` succeeds only when the tag is `v` plus the workspace version
//!   and the CHANGELOG has a non-empty section for it.
//! - `check-updater-key` succeeds only when the updater key in
//!   `crates/tray-app/tauri.release.conf.json` is the committed
//!   `keys/release/tray-updater.pub`, so a release cannot ship another key
//!   (the throwaway one of ticket 16 P4). It fails while that file is
//!   missing. The release workflow runs it; ordinary CI does not.
//! - `check-release-assets` reads the JSON of `gh release view <tag> --json
//!   assets` from stdin and succeeds only when the release has exactly its
//!   four assets, each fully uploaded: `TinyThing_X.Y.Z_x64-setup.exe`, its
//!   `.sig`, `latest.json` and `tinything-os-X.Y.Z-flashthing.zip` (the image
//!   the Flash guidance downloads, made by `just release-asset` in `os/`).
//!   The publish workflow runs it before it publishes a draft.
//! - `check-updater-signature` succeeds only when `<file.sig>` (the `.sig`
//!   file `tauri build` or `tauri signer sign` wrote) is a signature of
//!   `<file>` made with the secret half of the committed
//!   `keys/release/tray-updater.pub`, checked as the Tray app's updater checks
//!   a download; with `--version`, also only when it is signed for that app
//!   version (the Tray app requires the signed version to be the one
//!   latest.json announces). The Tauri CLI only warns when the secret
//!   `TAURI_SIGNING_PRIVATE_KEY` is not the pair of the configured key; this
//!   is the check that fails. The release workflow runs it; ordinary CI does
//!   not.
//!
//! A problem is a message on stderr and exit code 1.

use clap::{Args, Parser, Subcommand};
use release_tool::{
    DISTRO_CONF_PATH, Date, RELEASE_CONF_PATH, Section, UPDATER_KEY_PATH, Version, body,
    check_release_assets, check_tag, check_updater_key, check_updater_signature, cut,
    set_distro_version, set_workspace_version, workspace_repository,
};
use std::fs;
use std::io::{self, Read};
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
    /// Bumps the workspace version and the OS version, and moves Unreleased
    /// into the new version's section.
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
    /// Fails unless the release configuration's updater key is the committed
    /// keys/release/tray-updater.pub.
    CheckUpdaterKey,
    /// Fails unless the release of the tag has exactly its four assets; reads
    /// the JSON of `gh release view <tag> --json assets` from stdin.
    CheckReleaseAssets { tag: String },
    /// Fails unless the .sig file is a signature of the file made with the
    /// committed keys/release/tray-updater.pub's secret half.
    CheckUpdaterSignature {
        /// The app version the signature must be made for.
        #[arg(long)]
        version: Option<Version>,
        /// The signed file (the installer).
        file: PathBuf,
        /// Its .sig file.
        sig: PathBuf,
    },
}

/// Exactly one of a version and `--unreleased`: clap enforces it, so a
/// missing version means Unreleased.
#[derive(Args)]
#[group(required = true, multiple = false)]
struct NotesArgs {
    /// The version whose section to print.
    version: Option<Version>,
    /// Print the Unreleased section instead.
    #[arg(long)]
    unreleased: bool,
}

impl From<NotesArgs> for Section {
    fn from(args: NotesArgs) -> Self {
        match args.version {
            Some(version) => Self::Release(version),
            None => Self::Unreleased,
        }
    }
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
            let distro_conf = root.join(DISTRO_CONF_PATH);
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
            let bumped_conf = set_distro_version(&read(&distro_conf)?, version)
                .map_err(|error| error.to_string())?;
            write_all(&[
                (&cargo_toml, &bumped),
                (&distro_conf, &bumped_conf),
                (&changelog, &cut_changelog),
            ])?;
            println!(
                "Cut {version} ({date}). Now run `cargo update -w` to bring Cargo.lock along, then commit and tag v{version}."
            );
        }
        Command::Notes(args) => {
            let notes = body(&read(&changelog)?, args.into()).map_err(|error| error.to_string())?;
            if !notes.is_empty() {
                println!("{notes}");
            }
        }
        Command::CheckTag { tag } => {
            check_tag(&tag, &read(&cargo_toml)?, &read(&changelog)?)
                .map_err(|error| error.to_string())?;
        }
        Command::CheckUpdaterKey => {
            check_updater_key(
                &read(&root.join(RELEASE_CONF_PATH))?,
                &read_updater_key(root)?,
            )
            .map_err(|error| error.to_string())?;
            println!("The release configuration's updater key is {UPDATER_KEY_PATH}.");
        }
        Command::CheckReleaseAssets { tag } => {
            let version = Version::from_tag(&tag).map_err(|error| error.to_string())?;
            let mut list = String::new();
            io::stdin()
                .read_to_string(&mut list)
                .map_err(|error| format!("cannot read the asset list from stdin: {error}"))?;
            check_release_assets(&list, version).map_err(|error| error.to_string())?;
            println!("The release {tag} has all its assets.");
        }
        Command::CheckUpdaterSignature { version, file, sig } => {
            let pub_file = read_updater_key(root)?;
            let signed = fs::read(&file)
                .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
            check_updater_signature(&pub_file, &signed, &read(&sig)?, version)
                .map_err(|error| format!("{}: {error}", sig.display()))?;
            println!(
                "{} is a signature of {} with {UPDATER_KEY_PATH}.",
                sig.display(),
                file.display()
            );
        }
    }
    Ok(())
}

/// The committed `.pub` file of the Tray updater release key.
fn read_updater_key(root: &Path) -> Result<String, String> {
    let key = root.join(UPDATER_KEY_PATH);
    fs::read_to_string(&key).map_err(|error| {
        format!(
            "cannot read the committed Tray updater release key {}: {error}. Commit the .pub file of the release key (`tauri signer generate`) there.",
            key.display()
        )
    })
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// `<path>.tmp`, next to `path` so the rename stays on one volume.
fn temporary(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Writes every file to its temporary file, then renames them into place.
/// Nothing changes if a write fails; see the module's notes on a rename.
fn write_all(files: &[(&Path, &str)]) -> Result<(), String> {
    let mut staged: Vec<(PathBuf, &Path)> = Vec::new();
    for &(path, text) in files {
        let temporary = temporary(path);
        if let Err(error) = fs::write(&temporary, text) {
            let _ = fs::remove_file(&temporary);
            discard(&staged);
            return Err(format!("cannot write {}: {error}", temporary.display()));
        }
        staged.push((temporary, path));
    }
    for (done, (temporary, path)) in staged.iter().enumerate() {
        if let Err(error) = fs::rename(temporary, path) {
            discard(&staged[done..]);
            return Err(format!("cannot replace {}: {error}", path.display()));
        }
    }
    Ok(())
}

fn discard(staged: &[(PathBuf, &Path)]) {
    for (temporary, _) in staged {
        let _ = fs::remove_file(temporary);
    }
}
