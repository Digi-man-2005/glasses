#!/bin/sh
# Install the Glasses tarball for the current user (no root except for the udev rule).
#   ./install.sh            install to ~/.local/opt/glasses, enable the user service
#   ./install.sh --udev     also install the udev rule (asks for sudo)
#   ./install.sh --remove   remove everything this script installed (and restore the display first)
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
DEST="$HOME/.local/opt/glasses"
UNIT="$HOME/.config/systemd/user/glassesd.service"
if [ "${1:-}" = "--remove" ]; then
  systemctl --user disable --now glassesd.service 2>/dev/null || true
  [ -x "$DEST/bin/glassesd" ] && "$DEST/bin/glassesd" --restore-display || true
  rm -rf "$DEST" "$UNIT" "$HOME/.local/bin/glassesctl" "$HOME/.local/bin/glasses"
  echo "removed (a udev rule in /etc/udev/rules.d/99-glasses.rules, if you installed it, stays: remove it with sudo)"
  exit 0
fi
mkdir -p "$DEST" "$HOME/.local/bin" "$HOME/.config/systemd/user"
cp -R "$HERE/bin" "$DEST/"
cp "$HERE/glassesd.example.toml" "$DEST/" 2>/dev/null || true
ln -sf "$DEST/bin/glassesctl" "$HOME/.local/bin/glassesctl"
ln -sf "$DEST/bin/glasses-compositor" "$HOME/.local/bin/glasses"
cp "$HERE/glassesd.service" "$UNIT"
systemctl --user daemon-reload
systemctl --user enable --now glassesd.service
if [ "${1:-}" = "--udev" ]; then
  sudo cp "$HERE/99-glasses.rules" /etc/udev/rules.d/99-glasses.rules
  sudo udevadm control --reload-rules && sudo udevadm trigger
fi
echo "installed. glassesctl and glasses are in ~/.local/bin (add it to PATH if needed). Replug the glasses after installing the udev rule."
