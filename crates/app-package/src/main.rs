//! The packer: makes Device update keys and signed Device app packages.
//!
//! ```text
//! app-package keygen <stem>     writes <stem>.key and <stem>.pub
//! app-package pack --key <file>|- --version <v> [--local-protocol <n>] <elf> -o <out>
//! app-package verify --key <file.pub> <package>
//! ```
//!
//! `verify` checks a package as a Device that trusts only that public key
//! would: its signature, then its payload's length and hash. The release
//! workflow runs it with the committed release key, so a release cannot
//! bundle a package signed with another key.
//!
//! `pack --key -` reads the secret key (the text of a `.key` file) from
//! standard input: the release workflow pipes its secret in, so it never
//! lands in a file.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use app_package::{
    AppInfo, MAX_PAYLOAD_LEN, Package, TrustedKeys, Verifier, read_signing_key,
    read_signing_key_from, read_verifying_key, write_key_pair,
};
use clap::{Parser, Subcommand};
use protocol::SoftwareVersion;
use protocol::local::{LOCAL_PROTOCOL_VERSION, LocalProtocolVersion};

#[derive(Parser)]
#[command(about = "Makes Device update keys and signed Device app packages")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Makes a new Device update key pair: <stem>.key (secret) and
    /// <stem>.pub. Never replaces existing files.
    Keygen { stem: PathBuf },
    /// Packs a Device app binary into a signed package.
    Pack {
        /// The secret key file (<name>.key) to sign with; `-` reads it from
        /// standard input.
        #[arg(long)]
        key: PathBuf,
        /// The Device app's version, as it reports it: major.minor.patch.
        #[arg(long)]
        version: SoftwareVersion,
        /// The local socket protocol version the Device app speaks; by
        /// default the one this packer was built with.
        #[arg(long, default_value_t = LOCAL_PROTOCOL_VERSION.0)]
        local_protocol: u32,
        /// The Rust target the binary was built for.
        #[arg(long, default_value = "aarch64-unknown-linux-musl")]
        target: String,
        /// The Device app binary (ELF).
        binary: PathBuf,
        /// Where to write the package.
        #[arg(short = 'o', long)]
        output: PathBuf,
    },
    /// Checks that a package is whole and signed with one public key.
    Verify {
        /// The public key file (<name>.pub) the package must be signed with.
        #[arg(long)]
        key: PathBuf,
        /// The package.
        package: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("app-package: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Keygen { stem } => {
            write_key_pair(&stem).map_err(|error| error.to_string())?;
            println!(
                "wrote {} and {}",
                stem.with_extension("key").display(),
                stem.with_extension("pub").display()
            );
            Ok(())
        }
        Command::Pack {
            key,
            version,
            local_protocol,
            target,
            binary,
            output,
        } => {
            let key = if key == Path::new("-") {
                read_signing_key_from(std::io::stdin().lock(), Path::new("standard input"))
            } else {
                read_signing_key(&key)
            }
            .map_err(|error| error.to_string())?;
            let payload =
                std::fs::read(&binary).map_err(|error| format!("{}: {error}", binary.display()))?;
            if !payload.starts_with(b"\x7fELF") {
                return Err(format!("{}: not an ELF binary", binary.display()));
            }
            if payload.len() as u64 > MAX_PAYLOAD_LEN {
                return Err(format!(
                    "{}: {} bytes, more than the {MAX_PAYLOAD_LEN} a package may carry",
                    binary.display(),
                    payload.len()
                ));
            }
            let info = AppInfo {
                version,
                target,
                local_protocol: LocalProtocolVersion(local_protocol),
            };
            let package = app_package::build(payload, info, &key);
            write_package(&package, &output)
                .map_err(|error| format!("{}: {error}", output.display()))?;
            println!("wrote {}", output.display());
            Ok(())
        }
        Command::Verify { key, package } => {
            let trusted = TrustedKeys::from_keys([
                read_verifying_key(&key).map_err(|error| error.to_string())?
            ]);
            let read = std::fs::File::open(&package)
                .map_err(|error| error.to_string())
                .and_then(|file| Package::read_from(file).map_err(|error| error.to_string()))
                .map_err(|error| format!("{}: {error}", package.display()))?;
            let checked = Verifier::verify(&read, &trusted)
                .map_err(|error| format!("{}: {error}", package.display()))?;
            println!(
                "{} is signed with {}: Device app {}, payload sha256 {}",
                package.display(),
                key.display(),
                checked.version,
                checked.payload_sha256
            );
            Ok(())
        }
    }
}

/// Writes the package, leaving no half-written file behind on failure.
fn write_package(package: &Package, output: &std::path::Path) -> std::io::Result<()> {
    let written = std::fs::File::create(output).and_then(|file| {
        let mut writer = std::io::BufWriter::new(file);
        package.write_to(&mut writer)?;
        std::io::Write::flush(&mut writer)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(output);
    }
    written
}
