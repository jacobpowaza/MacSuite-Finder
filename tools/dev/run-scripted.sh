#!/bin/bash
# Run the app on a folder with scripted input and capture its window once.
# usage: tools/dev/run-scripted.sh <folder> "<MACSUITE_SCRIPT steps>" <capture-after-secs> /abs/out.png <title-substring>
#
# Script steps (see crates/finder/src/script.rs): wait S; move X Y; click X Y; dclick X Y;
# rclick X Y; press X Y; release X Y; scroll X Y DY; key ctrl+shift+n; type text;
# dndmove X Y; dnddrop X Y /abs/a /abs/b; dndleave; quit.
# Prefix menu: to send a step to the open menu, util: for the Settings / View Options window.
# Coordinates are window (or menu-local) coordinates.
#
# The app runs with --standalone (a running instance is never touched) and with HOME and every
# XDG_*_HOME pointed into a fixture folder, so nothing can reach the user's real Desktop, config,
# mimeapps.list or Trash. Fixture: $FX, default <dir of out.png>/fx (kept between runs, so
# settings persist; delete it for a clean start). Its user-dirs.dirs maps Desktop, Documents and
# the other user folders into $FX/home. The log goes to <out>.log.
DIR=$1; STEPS=$2; AFTER=$3; OUT=$4; TITLE=$5
[ -n "$OUT" ] && [ -n "$TITLE" ] || { echo "usage: $0 <folder> <steps> <secs> /abs/out.png <title>"; exit 2; }
FX=${FX:-$(dirname "$OUT")/fx}
mkdir -p "$FX"/{home,config,data,state,cache}
for d in Desktop Documents Downloads Music Pictures Public Templates Videos; do mkdir -p "$FX/home/$d"; done
[ -f "$FX/config/user-dirs.dirs" ] || cat > "$FX/config/user-dirs.dirs" <<DIRS
XDG_DESKTOP_DIR="\$HOME/Desktop"
XDG_DOCUMENTS_DIR="\$HOME/Documents"
XDG_DOWNLOAD_DIR="\$HOME/Downloads"
XDG_MUSIC_DIR="\$HOME/Music"
XDG_PICTURES_DIR="\$HOME/Pictures"
XDG_PUBLICSHARE_DIR="\$HOME/Public"
XDG_TEMPLATES_DIR="\$HOME/Templates"
XDG_VIDEOS_DIR="\$HOME/Videos"
DIRS
cd "$(dirname "$0")/../.." || exit 1
HOME=$FX/home XDG_CONFIG_HOME=$FX/config XDG_DATA_HOME=$FX/data XDG_STATE_HOME=$FX/state XDG_CACHE_HOME=$FX/cache \
  MACSUITE_SCRIPT="$STEPS" timeout "${T:-15}" ./target/debug/macsuite-finder --standalone "$DIR" > "$OUT.log" 2>&1 &
PID=$!
sleep "$AFTER"
"$(dirname "$0")/shootwin.sh" "$OUT" "$TITLE"
wait $PID 2>/dev/null
grep -E "ERROR|panicked" "$OUT.log" | head
