#!/bin/sh
# Install the Spine command-line tool.
#
#   curl -fsSL https://raw.githubusercontent.com/cerebellar-ai/spine/main/install.sh | sh
#
# Downloads the `spine` binary for this machine from the project's GitHub
# releases, checks it against the published SHA-256, and puts it in
# ~/.local/bin. Nothing needs root.
#
#   SPINE_VERSION       a release to install, such as 0.14.0 (default: the latest)
#   SPINE_INSTALL_DIR   where to put the binary (default: ~/.local/bin)
#
# Where no binary is published for a platform, the script builds from source
# when a Rust toolchain (cargo) is present, and says so otherwise.
set -eu

REPOSITORY="cerebellar-ai/spine"
INSTALL_DIR="${SPINE_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${SPINE_VERSION:-}"

say() { printf '%s\n' "$*"; }
fail() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

from_source() {
    have cargo || fail "$1
Install a Rust toolchain (https://rustup.rs) and run this script again, or build it yourself:
  cargo install --git https://github.com/$REPOSITORY --locked spine-cli"
    say "$1"
    say "Building from source with cargo. This takes a few minutes."
    if [ -n "$VERSION" ]; then
        cargo install --git "https://github.com/$REPOSITORY" --tag "v$VERSION" --locked spine-cli
    else
        cargo install --git "https://github.com/$REPOSITORY" --locked spine-cli
    fi
    say "Installed spine with cargo (usually into ~/.cargo/bin)."
    exit 0
}

case "$(uname -s)" in
    Darwin) os="apple-darwin" ;;
    Linux) os="unknown-linux-musl" ;;
    *) from_source "No spine binary is published for $(uname -s)." ;;
esac
case "$(uname -m)" in
    arm64 | aarch64) arch="aarch64" ;;
    x86_64 | amd64) arch="x86_64" ;;
    *) from_source "No spine binary is published for $(uname -m) processors." ;;
esac
target="$arch-$os"
archive="spine-$target.tar.gz"

have curl || fail "curl is needed to download spine."
have tar || fail "tar is needed to unpack spine."

VERSION="${VERSION#v}"
if [ -n "$VERSION" ]; then
    base="https://github.com/$REPOSITORY/releases/download/v$VERSION"
else
    base="https://github.com/$REPOSITORY/releases/latest/download"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT INT TERM

say "Downloading $archive"
if ! curl -fsSL --proto '=https' --tlsv1.2 -o "$work/$archive" "$base/$archive"; then
    from_source "Could not download $base/$archive."
fi
curl -fsSL --proto '=https' --tlsv1.2 -o "$work/$archive.sha256" "$base/$archive.sha256" ||
    fail "Could not download the checksum of $archive; nothing was installed."

expected="$(awk '{print $1; exit}' "$work/$archive.sha256")"
if have sha256sum; then
    actual="$(sha256sum "$work/$archive" | awk '{print $1}')"
elif have shasum; then
    actual="$(shasum -a 256 "$work/$archive" | awk '{print $1}')"
else
    fail "Neither sha256sum nor shasum is available to check the download; nothing was installed."
fi
[ -n "$expected" ] && [ "$expected" = "$actual" ] ||
    fail "The download does not match its published SHA-256; nothing was installed."

tar -xzf "$work/$archive" -C "$work"
[ -f "$work/spine" ] || fail "The archive holds no spine binary; nothing was installed."

mkdir -p "$INSTALL_DIR"
chmod 755 "$work/spine"
mv -f "$work/spine" "$INSTALL_DIR/spine"

say "Installed $("$INSTALL_DIR/spine" version) to $INSTALL_DIR/spine"
case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *)
        say ""
        say "$INSTALL_DIR is not on your PATH. Add it, for example:"
        say "  echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.profile"
        ;;
esac
say ""
say "Next: spine auth login"
