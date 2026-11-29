use std::path::Path;

#[path = "src/command_names.rs"]
mod command_names;

fn main() {
    // The Tauri shell exists on Windows only so far (see Cargo.toml). A build
    // script runs on the host, so the target comes from Cargo, not `cfg`.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        // Tauri embeds the settings window's files into the binary.
        println!("cargo:rerun-if-changed=ui/dist");
        assert!(
            Path::new("ui/dist/index.html").is_file(),
            "the settings window is not built: run `npm ci && npm run build` in crates/tray-app/ui"
        );
        let attributes = tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(command_names::COMMANDS));
        tauri_build::try_build(attributes).expect("tauri-build failed");
    }
}
