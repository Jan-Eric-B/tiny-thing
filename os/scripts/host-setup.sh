#!/usr/bin/env bash
# One-time setup of the TinyThing OS build and flash tools on the Ubuntu 24.04
# build VM (ADR-0008). Safe to run again. Run as your normal user; it asks for
# sudo where needed.
set -euo pipefail

KAS_VERSION="5.5"
FLASHTHING_VERSION="v0.6.0"
FLASHTHING_SHA256="9148cf88b2c19e0ef4acf8f0eb94c7a5127400ea08e7b0af2d3539e564a99141"
SUPERBIRD_TOOL_COMMIT="5975545205c7894ccc53c285726ce5350834f0d4"
PYAMLBOOT_COMMIT="d2857f4371bcdb7a90d885f24987e03b6d647a8a"
# Same versions as on Windows (README.md, "Device binaries") and in CI (the
# device-build action); os/scripts/test-device-build-pins.sh checks that they agree.
RUST_VERSION="1.100.0"
CARGO_ZIGBUILD_VERSION="0.24.1"
ZIGLANG_VERSION="0.17.1"

TOOLS_DIR="$HOME/tools"
BIN_DIR="$HOME/.local/bin"

echo "== Disk space for the build (wants 80-100 GB free)"
df -h "$HOME"

echo "== Ubuntu packages: podman, just, git, python, libusb, usbutils, usbip, a C toolchain"
sudo apt-get update
sudo apt-get install -y podman just git pipx python3-venv libusb-1.0-0 usbutils unzip \
  hwdata file build-essential linux-tools-generic "linux-tools-$(uname -r)" "linux-modules-extra-$(uname -r)"
pipx ensurepath >/dev/null

echo "== usbip client (receives the Car Thing from usbipd-win on Windows)"
echo vhci-hcd | sudo tee /etc/modules-load.d/vhci-hcd.conf >/dev/null
sudo modprobe vhci-hcd

echo "== kas $KAS_VERSION (provides kas-container)"
pipx install --force "kas==$KAS_VERSION"

mkdir -p "$TOOLS_DIR" "$BIN_DIR"

echo "== flashthing-cli $FLASHTHING_VERSION"
ft="$BIN_DIR/flashthing-cli"
if ! echo "$FLASHTHING_SHA256  $ft" | sha256sum -c --status 2>/dev/null; then
  curl -fL -o "$ft.download" \
    "https://github.com/JoeyEamigh/flashthing/releases/download/$FLASHTHING_VERSION/flashthing-cli-linux-x86_64"
  echo "$FLASHTHING_SHA256  $ft.download" | sha256sum -c -
  mv "$ft.download" "$ft"
  chmod +x "$ft"
fi
# udev rule for the Car Thing in USB mode. `--setup` installs it through
# pkexec, which a server install lacks; it always leaves the rule in /tmp.
# (The CLI reports its own version, 0.1.0; the checksum pins the release.)
"$ft" --setup || true
sudo install -m 0644 /tmp/98-superbird.rules /etc/udev/rules.d/98-superbird.rules
sudo udevadm control --reload-rules
sudo udevadm trigger

echo "== superbird-tool (for the backup) at $SUPERBIRD_TOOL_COMMIT"
st="$TOOLS_DIR/superbird-tool"
if [ ! -d "$st/.git" ]; then
  git clone https://github.com/bishopdynamics/superbird-tool "$st"
fi
git -C "$st" fetch --quiet origin
git -C "$st" checkout --quiet "$SUPERBIRD_TOOL_COMMIT"
python3 -m venv "$st/.venv"
"$st/.venv/bin/pip" install --quiet "git+https://github.com/superna9999/pyamlboot@$PYAMLBOOT_COMMIT"

echo "== Rust $RUST_VERSION, cargo-zigbuild $CARGO_ZIGBUILD_VERSION and zig $ZIGLANG_VERSION (Device binaries, \`just device-binaries\`)"
if [ ! -x "$HOME/.cargo/bin/rustup" ]; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION"
fi
"$HOME/.cargo/bin/rustup" toolchain install "$RUST_VERSION" --profile minimal
"$HOME/.cargo/bin/rustup" default "$RUST_VERSION"
"$HOME/.cargo/bin/rustup" target add aarch64-unknown-linux-musl
if ! "$HOME/.cargo/bin/cargo" zigbuild --help >/dev/null 2>&1 \
  || [ "$("$HOME/.cargo/bin/cargo-zigbuild" --version 2>/dev/null | awk '{print $2}')" != "$CARGO_ZIGBUILD_VERSION" ]; then
  "$HOME/.cargo/bin/cargo" install cargo-zigbuild --locked --version "$CARGO_ZIGBUILD_VERSION"
fi
# zig from PyPI, as on Windows; the Justfile points CARGO_ZIGBUILD_PYTHON_PATH here.
python3 -m venv "$TOOLS_DIR/ziglang"
"$TOOLS_DIR/ziglang/bin/pip" install --quiet "ziglang==$ZIGLANG_VERSION"
# login shells (`bash -lc`) find cargo through ~/.profile
grep -qs 'cargo/env' "$HOME/.profile" || echo '. "$HOME/.cargo/env"' >> "$HOME/.profile"

echo
echo "Done. Open a new shell so ~/.local/bin and ~/.cargo/bin are on PATH, then check:"
echo "  kas-container --version && podman --version && just --version && flashthing-cli --version && cargo zigbuild --help >/dev/null"
