#!/bin/sh
# Installs the latest Ktrlr release of a channel, Stable unless you pick Dev:
#
#   curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh
#   curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh -s -- --channel dev
#
# A picked channel goes into a new settings.json (the app's updates) and a new
# daemon.json (`ktrl update` without the app); existing files keep theirs.
# Until a first build is promoted to Stable, a default install takes Dev.
#
# macOS: Ktrlr.app into /Applications (KTRLR_INSTALL_DIR to pick another
# folder), keeping a certificate signature intact; ad hoc and unsigned builds
# get a PATH for Finder launches and are signed ad hoc again. Linux: the app
# into ~/.local/share/ktrlr/app with a launcher entry; the rest of
# ~/.local/share/ktrlr is the daemon's data and the core, which a reinstall
# keeps. Both link `ktrlr` in
# ~/.local/bin. On first start the app asks to install its pinned herdr-core,
# and it keeps itself current after that. Running this again reinstalls.
set -eu

releases=${KTRLR_RELEASES_URL:-https://github.com/hay-kot/ktrlr/releases}
bin="$HOME/.local/bin"

say() { printf '%s\n' "$*"; }
fail() { say "ktrlr: $*" >&2; exit 1; }

channel=stable
picked=
while [ $# -gt 0 ]; do
  case $1 in
    --channel) [ $# -ge 2 ] || fail "--channel needs dev or stable"; channel=$2; picked=1; shift 2 ;;
    --channel=*) channel=${1#--channel=}; picked=1; shift ;;
    *) fail "unknown argument $1 (usage: install.sh [--channel dev|stable])" ;;
  esac
done
case $channel in
  stable | dev) ;;
  *) fail "no channel $channel: pick dev or stable" ;;
esac
need() { command -v "$1" >/dev/null 2>&1 || fail "needs $1"; }
need curl
need tar

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  *) fail "no build for $(uname -s); build from source: https://github.com/hay-kot/ktrlr#build-from-source" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=aarch64 ;;
  *) fail "no build for $(uname -m)" ;;
esac
if [ "$os" = macos ] && [ "$arch" = x86_64 ]; then
  # Rosetta reports x86_64 even on Apple Silicon.
  if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ] ||
     [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
    arch=aarch64
  else
    fail "Intel Macs aren't supported; build from source: https://github.com/hay-kot/ktrlr#build-from-source"
  fi
fi
target="$os-$arch"

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# One retry: a GitHub download hiccup should not end an install.
manifest() { curl --proto-redir =https -fsSL "$releases/download/channels/$1.json" -o "$tmp/latest.json" || curl --proto-redir =https -fsSL "$releases/download/channels/$1.json" -o "$tmp/latest.json"; }
if ! manifest "$channel"; then
  [ "$channel" = stable ] && [ -z "$picked" ] || fail "cannot read the $channel channel from $releases"
  say "No Stable release to read yet; installing the Dev channel's latest."
  channel=dev
  manifest dev || fail "cannot reach $releases"
fi
# Read without jq: the manifest is flat enough for sed once spaces are gone.
# Only "targets": "ktrl" names the same platforms, for the bare daemon. Its
# entries are flat, so the first "}}" closes "targets".
targets=$(tr -d '\n ' < "$tmp/latest.json" | sed -n 's/.*"targets":{//p' | sed 's/}}.*/}/')
entry=$(printf '%s' "$targets" | sed -n "s/.*\"$target\":{\([^}]*\)}.*/\1/p")
url=$(printf '%s' "$entry" | sed -n 's/.*"url":"\([^"]*\)".*/\1/p')
want=$(printf '%s' "$entry" | sed -n 's/.*"sha256":"\([^"]*\)".*/\1/p')
version=$(tr -d '\n ' < "$tmp/latest.json" | sed -n 's/^{"version":"\([^"]*\)".*/\1/p')
[ -n "$url" ] && [ -n "$want" ] || fail "no build for $target yet"

say "Installing Ktrlr ${version:-} for $target..."
curl --proto-redir =https -fsSL "$url" -o "$tmp/app.tar.gz" || fail "download failed"
[ "$(sha256 "$tmp/app.tar.gz")" = "$want" ] || fail "download is damaged (checksum mismatch); try again"
tar -xzf "$tmp/app.tar.gz" -C "$tmp"
mkdir -p "$bin"

# Daemon data and the core never sit in an app folder: replacing one that holds
# them would delete the person's sessions, tasks and core (t-erw08upb).
only_app() {
  [ -d "$1" ] || return 0
  for kept in machine_id core bin run drive repos; do
    [ -e "$1/$kept" ] && fail "$1 holds $kept, so it is not only the app; move it away and run this again"
  done
  for db in "$1"/*.db; do
    [ -e "$db" ] && fail "$1 holds $(basename "$db"), so it is not only the app; move it away and run this again"
  done
  return 0
}

if [ "$os" = linux ]; then
  data=${XDG_DATA_HOME:-$HOME/.local/share}
  home="$data/ktrlr/app"
  only_app "$home"
  only_app "$home.new"
  mkdir -p "$data/ktrlr"
  rm -rf "$home.new"
  mv "$tmp/ktrlr" "$home.new"
  rm -rf "$home"
  mv "$home.new" "$home"
  ln -sfn "$home/ktrlr" "$bin/ktrlr"
  [ -x "$home/ktrl" ] && ln -sfn "$home/ktrl" "$bin/ktrl"
  mkdir -p "$data/applications" "$data/icons/hicolor/scalable/apps"
  cp "$home/ktrlr.svg" "$data/icons/hicolor/scalable/apps/ktrlr.svg"
  [ -d "$home/icons" ] && cp -R "$home/icons/." "$data/icons/hicolor/"
  cat > "$data/applications/ktrlr.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Ktrlr
Comment=Terminals and coding agents that keep running
Exec=$bin/ktrlr %u
Icon=ktrlr
Terminal=false
Categories=Development;
StartupWMClass=ktrlr
MimeType=x-scheme-handler/ktrlr;
EOF
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" 2>/dev/null || true
  # ktrlr:// links (a browser, an approval) open the app.
  command -v xdg-mime >/dev/null 2>&1 && xdg-mime default ktrlr.desktop x-scheme-handler/ktrlr 2>/dev/null || true
  [ -f "$data/icons/hicolor/icon-theme.cache" ] && gtk-update-icon-cache -f -t "$data/icons/hicolor" >/dev/null 2>&1 || true
  # Plasma remembers a missing icon until it is told the theme changed,
  # so a fresh install shows an empty page in the taskbar.
  command -v dbus-send >/dev/null 2>&1 &&
    dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 2>/dev/null || true
else
  apps=${KTRLR_INSTALL_DIR:-/Applications}
  app="$apps/Ktrlr.app"
  mkdir -p "$apps" 2>/dev/null || true
  # The updater swaps the bundle in place, so it needs this folder writable too.
  [ -w "$apps" ] || fail "cannot write to $apps; rerun with KTRLR_INSTALL_DIR=\$HOME/Applications"
  # Prepared in the temp folder, so Spotlight never indexes a half-made
  # bundle under a temporary name in Applications.
  # Never change a certificate-signed bundle: macOS permissions follow its
  # signing identity. Only unsigned/ad-hoc builds need this PATH.
  signed=false
  if signature=$(/usr/bin/codesign -dvv "$tmp/Ktrlr.app" 2>&1); then
    if printf '%s\n' "$signature" | grep -q '^Authority=Developer ID Application:'; then
      signed=true
    elif ! printf '%s\n' "$signature" | grep -qx 'Signature=adhoc'; then
      fail "cannot determine app signature: $signature"
    fi
  elif ! printf '%s\n' "$signature" | grep -q ': code object is not signed at all$'; then
    fail "cannot determine app signature: $signature"
  fi
  if [ "$signed" = true ]; then
    /usr/bin/codesign --verify --deep --strict "$tmp/Ktrlr.app" || fail "invalid app signature"
  else
    /usr/libexec/PlistBuddy -c "Add :LSEnvironment:PATH string $bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" "$tmp/Ktrlr.app/Contents/Info.plist"
    /usr/bin/codesign --force --sign - "$tmp/Ktrlr.app" >/dev/null 2>&1
  fi
  rm -rf "$app"
  mv "$tmp/Ktrlr.app" "$app"
  ln -sfn "$app/Contents/MacOS/Ktrlr" "$bin/ktrlr"
  [ -x "$app/Contents/MacOS/ktrl" ] && ln -sfn "$app/Contents/MacOS/ktrl" "$bin/ktrl"
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" 2>/dev/null || true
fi

say "Ktrlr ${version:-} is installed. Open it from your apps, or run: ktrlr"
case ":$PATH:" in
  *":$bin:"*) ;;
  *) say "Add $bin to your PATH to use ktrlr from a terminal." ;;
esac

# Only a picked channel is written, and only into a file that is not there yet:
# without one, the app settles its own (Stable for a new install).
if [ -n "$picked" ]; then
  config=${XDG_CONFIG_HOME:-$HOME/.config}/ktrlr
  mkdir -p "$config"
  for file in settings.json daemon.json; do
    if [ -e "$config/$file" ]; then
      say "$config/$file exists: set \"updates\": {\"channel\": \"$channel\"} there to change its channel."
    else
      printf '{\n  "updates": { "channel": "%s" }\n}\n' "$channel" > "$config/$file"
    fi
  done
fi
