#!/bin/bash
# Capture ONLY the app's own window, and only while it is the active window with a matching
# title. Never captures anything else on the user's screen.
# usage: tools/dev/shootwin.sh /abs/out.png title-substring
# Needs Hyprland (hyprctl), jq and grim. Window screenshots include a 12 px margin, so
# screenshot coordinates = window coordinates + 12.
OUT=$1; TITLE=$2
[ -n "$OUT" ] && [ -n "$TITLE" ] || { echo "usage: $0 /abs/out.png title-substring"; exit 2; }
J=$(hyprctl activewindow -j)
cls=$(echo "$J" | jq -r .class); t=$(echo "$J" | jq -r .title)
if [ "$cls" != "dev.macsuite.Finder" ] || [[ "$t" != *"$TITLE"* ]]; then
  echo "target not in front ($cls); not capturing"; exit 1
fi
A=$(echo "$J" | jq -r '"\(.at[0]-12),\(.at[1]-12) \(.size[0]+24)x\(.size[1]+24)"')
grim -g "$A" "$OUT"
