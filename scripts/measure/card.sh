#!/bin/bash
# card.sh <run dir>...: in-world card time per frame (card meter, last 4 windows of 256 frames) and frame median.
for d in "$@"; do
  s=$(grep -m1 "in the world" $d/runtime.log | cut -c12-19)
  c=$(grep "card time of the title's lists by what they bind" $d/runtime.log | awk -v s="$s" '{t=substr($1,12,8); if (t>s) print}' | grep -o "frames: [0-9.]* ms" | awk '{print $2}' | tail -3 | tr '\n' ' ')
  f=$(bash "$(dirname "$0")/chains.sh" $d 2>/dev/null | grep -o "frame median [0-9.]* ms" | head -1)
  echo "$(basename $d): card (last 3 windows of 256 frames) $c| $f"
done
