#!/bin/sh
# Puts the hwt binary at bin/hwt. herdr runs this after `herdr plugin install` ([[build]] in herdr-plugin.toml).
# Downloads the release build for this platform and checks its sha256; builds with cargo when no release fits.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' herdr-plugin.toml | head -n 1)
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  *) target= ;;
esac
url=${HWT_RELEASE_URL:-https://github.com/seanparkcodes/herdr-worktree/releases/download/v$version}
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

mkdir -p bin
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
got=
if [ -z "${HWT_BUILD_FROM_SOURCE:-}" ] && [ -n "$target" ] &&
   curl -fsSL "$url/hwt-$target.tar.gz" -o "$tmp/h.tgz" 2>/dev/null &&
   curl -fsSL "$url/hwt-$target.tar.gz.sha256" -o "$tmp/h.sha" 2>/dev/null; then
  if [ "$(cut -d' ' -f1 "$tmp/h.sha")" != "$(sha256 "$tmp/h.tgz")" ]; then
    echo "hwt: checksum mismatch for hwt-$target.tar.gz from $url" >&2
    exit 1
  fi
  tar -xzf "$tmp/h.tgz" -C "$tmp"
  got="release v$version ($target)"
elif command -v cargo >/dev/null; then
  cargo build --release --locked --quiet
  cp target/release/hwt "$tmp/hwt"
  got="cargo build"
else
  if [ -n "${HWT_BUILD_FROM_SOURCE:-}" ]; then
    echo "hwt: HWT_BUILD_FROM_SOURCE is set but cargo is not installed" >&2
  else
    echo "hwt: no release build for $(uname -s) $(uname -m) at $url, and cargo is not installed" >&2
  fi
  exit 1
fi
mv -f "$tmp/hwt" bin/hwt
chmod +x bin/hwt
bin/hwt help >/dev/null

# Agents call `hwt`. Link it into ~/.local/bin unless something else already owns that name.
link="$HOME/.local/bin/hwt"
if [ ! -e "$link" ] || { [ -L "$link" ] && case "$(readlink "$link")" in */bin/hwt) true ;; *) false ;; esac; }; then
  mkdir -p "$HOME/.local/bin"
  ln -sf "$PWD/bin/hwt" "$link"
  echo "hwt: installed from $got, linked $link"
else
  echo "hwt: installed from $got at $PWD/bin/hwt ($link exists and was left alone)"
fi
if [ -z "$(git config --global --get hwt.worktreeRoot 2>/dev/null)" ]; then
  echo "hwt: worktrees go to Herdr's worktree directory. To choose where: git config --global hwt.worktreeRoot <dir> (see the README)"
fi
