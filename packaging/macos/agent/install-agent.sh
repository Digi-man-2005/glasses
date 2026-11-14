#!/bin/sh
# Start glassesd at login (a per-user launchd agent). Usage: install-agent.sh [/Applications/Glasses.app] | --remove
set -eu
LABEL=io.github.digi-man-2005.glassesd
DEST="$HOME/Library/LaunchAgents/$LABEL.plist"
if [ "${1:-}" = "--remove" ]; then
  launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
  # put the display back if the daemon was killed mid-change (safe when there is nothing to restore)
  APP=${2:-/Applications/Glasses.app}
  [ -x "$APP/Contents/Resources/bin/glassesd" ] && "$APP/Contents/Resources/bin/glassesd" --restore-display || true
  rm -f "$DEST"; echo "removed"; exit 0
fi
APP=${1:-/Applications/Glasses.app}
[ -x "$APP/Contents/Resources/bin/glassesd" ] || { echo "glassesd not found in $APP"; exit 1; }
mkdir -p "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
HERE=$(cd "$(dirname "$0")" && pwd)
sed -e "s|@APP@|$APP|g" -e "s|@HOME@|$HOME|g" "$HERE/$LABEL.plist" > "$DEST"
launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
launchctl bootstrap "gui/$(id -u)" "$DEST"
echo "glassesd will now start at login (log: ~/Library/Logs/glassesd.log)"
