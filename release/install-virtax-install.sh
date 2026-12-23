#!/bin/sh
set -eu

DEFAULT_BASE_URL="https://storage.googleapis.com/virtax-releases"
BASE_URL="${VIRTAX_BASE_URL:-$DEFAULT_BASE_URL}"
VERSION="${VIRTAX_VERSION:-}"
INSTALL_DIR="${VIRTAX_INSTALL_DIR:-$PWD}"

if [ -z "$BASE_URL" ]; then
    echo "VIRTAX_BASE_URL cannot be empty" >&2
    exit 1
fi

BASE_URL=${BASE_URL%/}

os=$(uname -s | tr '[:upper:]' '[:lower:]')
arch=$(uname -m)

case "$os" in
darwin | linux) ;;
*)
    echo "unsupported operating system: $os" >&2
    exit 1
    ;;
esac

# virtax-install for Linux is built against the GNU C library and needs 2.34 or later (Ubuntu 22.04, Debian 12 and later).
if [ "$os" = linux ]; then
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{print $2}')
    if [ -z "$glibc" ] || [ "$(printf '%s\n' 2.34 "$glibc" | sort -V | head -n 1)" != 2.34 ]; then
        echo "virtax-install needs the GNU C library 2.34 or later, and this computer has ${glibc:-none that getconf can tell}" >&2
        exit 1
    fi
fi

# Named as each system's release files are: arm64 on macOS, aarch64 on Linux, as uname -m says it there.
case "$os:$arch" in
linux:x86_64 | linux:amd64) arch=x86_64 ;;
darwin:arm64 | darwin:aarch64) arch=arm64 ;;
linux:arm64 | linux:aarch64) arch=aarch64 ;;
*)
    echo "unsupported architecture: $arch" >&2
    exit 1
    ;;
esac

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "required command not found: $1" >&2
        exit 1
    fi
}

need curl

verify_sha256() {
    expected=$1
    file=$2
    if command -v sha256sum >/dev/null 2>&1; then
        actual=$(sha256sum "$file" | awk '{print $1}')
    elif command -v shasum >/dev/null 2>&1; then
        actual=$(shasum -a 256 "$file" | awk '{print $1}')
    else
        echo "neither sha256sum nor shasum is installed" >&2
        exit 1
    fi
    if [ "$actual" != "$expected" ]; then
        echo "checksum mismatch for $file (expected $expected, got $actual)" >&2
        exit 1
    fi
}

if [ -z "$VERSION" ]; then
    VERSION=$(curl -fsSL --retry 3 "$BASE_URL/releases/latest" | tr -d '[:space:]')
    if [ -z "$VERSION" ]; then
        echo "could not determine latest version from $BASE_URL/releases/latest" >&2
        exit 1
    fi
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

release_url="$BASE_URL/releases/$VERSION"
program="virtax-install-$os-$arch"

printf 'Installing virtax-install %s (%s-%s)...\n' "$VERSION" "$os" "$arch"
curl -fsSL --retry 3 -o "$scratch/SHA256SUMS" "$release_url/SHA256SUMS"

expected=$(awk -v file="$program" '$2 == file || $2 == ("*" file) { print $1; exit }' "$scratch/SHA256SUMS")
if [ -z "$expected" ]; then
    echo "no prebuilt virtax-install for $os-$arch in release $VERSION" >&2
    exit 1
fi

curl -fsSL --retry 3 -o "$scratch/$program" "$release_url/$program"
verify_sha256 "$expected" "$scratch/$program"

mkdir -p "$INSTALL_DIR"
install -m 0755 "$scratch/$program" "$INSTALL_DIR/virtax-install.new"
mv -f "$INSTALL_DIR/virtax-install.new" "$INSTALL_DIR/virtax-install"

printf 'Installed virtax-install %s to %s/virtax-install\n' "$VERSION" "$INSTALL_DIR"

# Only a release N.N.N is attested.
if printf '%s\n' "$VERSION" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+'; then
    printf '\nThis script checks the program against the release'"'"'s SHA256SUMS only. To check where it was built too, with the GitHub CLI:\n'
    printf '  curl -fsSLO %s/%s\n' "$release_url" "$program"
    printf '  gh attestation verify %s --repo boxd-sh/virtax --signer-workflow boxd-sh/virtax/.github/workflows/release.yml --source-ref refs/heads/main\n' "$program"
fi

printf '\nWrite a starter cluster file beside it with:\n  %s/virtax-install init\n' "$INSTALL_DIR"
