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

TOOLS_DIR="$HOME/tools"
BIN_DIR="$HOME/.local/bin"

echo "== Disk space for the build (wants 80-100 GB free)"
df -h "$HOME"

echo "== Ubuntu packages: podman, just, git, python, libusb, usbutils, usbip"
sudo apt-get update
sudo apt-get install -y podman just git pipx python3-venv libusb-1.0-0 usbutils unzip \
  hwdata linux-tools-generic "linux-tools-$(uname -r)" "linux-modules-extra-$(uname -r)"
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

echo
echo "Done. Open a new shell so ~/.local/bin is on PATH, then check:"
echo "  kas-container --version && podman --version && just --version && flashthing-cli --version"
