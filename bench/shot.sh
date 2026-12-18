#!/bin/sh
# shot.sh <delay> <out.png> : screenshot the first window whose title starts with "bench"
sleep "$1"
g=$(hyprctl clients -j | python3 -c "
import json,sys
for c in json.load(sys.stdin):
  if c['title'].startswith('bench'): print(f\"{c['at'][0]},{c['at'][1]} {c['size'][0]}x{c['size'][1]}\"); break")
grim -g "$g" "$2"
