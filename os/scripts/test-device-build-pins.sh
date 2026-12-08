#!/bin/sh
# Checks that the Device build tools have one version everywhere they are
# pinned: the device-build action (what ci.yml and release.yml build with), the
# build VM's setup script and os/README.md ("Device binaries").
# Run from anywhere: sh os/scripts/test-device-build-pins.sh [repo root]
set -u

root=${1:-$(cd "$(dirname "$0")/../.." && pwd)}
action="$root/.github/actions/device-build/action.yml"
setup="$root/os/scripts/host-setup.sh"
readme="$root/os/README.md"

# The default of an input in the action.
action_default() {
    awk -v input="$1" '
        $0 ~ "^  " input ":" { found = 1; next }
        found && /^    default:/ { gsub(/["\r]/, "", $2); print $2; exit }
    ' "$action"
}

# The value of NAME="value" in the setup script.
setup_value() {
    sed -n "s/^$1=\"\(.*\)\"\r\{0,1\}\$/\1/p" "$setup" | head -n 1
}

# The version in the comment after a README install command.
readme_version() {
    sed -n "s/^.*$1.*# *\([0-9][0-9.]*\).*\$/\1/p" "$readme" | head -n 1
}

failures=0

# agree <tool> <action> <setup script> <README>
agree() {
    tool=$1
    shift
    for v in "$@"; do
        if [ -z "$v" ]; then
            echo "FAIL: $tool: a pinned version could not be read (action, setup script, README: $*)"
            failures=$((failures + 1))
            return
        fi
    done
    if [ "$1" = "$2" ] && [ "$1" = "$3" ]; then
        echo "ok: $tool $1"
    else
        echo "FAIL: $tool differs: action $1, host-setup.sh $2, README.md $3"
        failures=$((failures + 1))
    fi
}

agree cargo-zigbuild \
    "$(action_default cargo-zigbuild-version)" \
    "$(setup_value CARGO_ZIGBUILD_VERSION)" \
    "$(readme_version 'cargo install cargo-zigbuild')"
agree ziglang \
    "$(action_default ziglang-version)" \
    "$(setup_value ZIGLANG_VERSION)" \
    "$(readme_version 'pip install ziglang')"

[ "$failures" -eq 0 ]
