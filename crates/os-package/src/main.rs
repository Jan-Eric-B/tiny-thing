//! The packer: makes signed OS update packages. Keys are the App update
//! keys (`app-package keygen`): one key signs both kinds of package.
//!
//! ```text
//! os-package pack --key <file> --version <v> --boot <file> --root <file> -o <out>
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use os_package::{OsPackage, read_signing_key};
use protocol::SoftwareVersion;

#[derive(Parser)]
#[command(about = "Makes signed OS update packages")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Packs the boot and root images of a TinyThing OS into a signed
    /// package.
    Pack {
        /// The secret key file (<name>.key) to sign with.
        #[arg(long)]
        key: PathBuf,
        /// The TinyThing OS version, as its os-release states it:
        /// major.minor.patch.
        #[arg(long)]
        version: SoftwareVersion,
        /// The boot partition's FAT image (boot.vfat); trailing zero blocks
        /// are left out.
        #[arg(long)]
        boot: PathBuf,
        /// The root partition's squashfs image.
        #[arg(long)]
        root: PathBuf,
        /// Where to write the package.
        #[arg(short = 'o', long)]
        output: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("os-package: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), String> {
    let Command::Pack {
        key,
        version,
        boot,
        root,
        output,
    } = command;
    let key = read_signing_key(&key).map_err(|error| error.to_string())?;
    let boot_image = read_image(&boot)?;
    let root_image = read_image(&root)?;
    if boot_image.get(510..512) != Some(&[0x55, 0xaa]) {
        return Err(format!(
            "{}: not a FAT image (no boot sector signature)",
            boot.display()
        ));
    }
    if !root_image.starts_with(b"hsqs") {
        return Err(format!("{}: not a squashfs image", root.display()));
    }
    let package = OsPackage::build(version, &boot_image, &root_image, &key)
        .map_err(|error| error.to_string())?;
    write_package(&package, &output).map_err(|error| format!("{}: {error}", output.display()))?;
    println!(
        "wrote {} (boot {} of {} bytes, root {} bytes)",
        output.display(),
        package.manifest().boot.len,
        boot_image.len(),
        package.manifest().root.len
    );
    Ok(())
}

fn read_image(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Writes the package, leaving no half-written file behind on failure.
fn write_package(package: &OsPackage, output: &Path) -> std::io::Result<()> {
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
