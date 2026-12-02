#!/bin/bash
# chains.sh <run dir>: per-chain numbers of a run (frame median, submitting thread, translators, refreshes),
# from its in-world log lines, the first 10 s in the world left out (streaming).
d=$1; log=$d/runtime.log
s=$(grep -n "in the world" $log | head -1 | cut -d: -f1); s=${s:-1}
tail -n +$((s + 10)) $log > /tmp/ch.$$  # (the first 10 s in the world: streaming in)
avg() { sort -n | awk '{a[NR]=$1} END{if(NR) printf "%.1f", a[int((NR+1)/2)]; else printf "-"}'; }  # (a median)
fm=$(grep "frame_times: frame times" /tmp/ch.$$ | sed 's/.*median \([0-9.]*\) ms.*/\1/' | sort -n | awk '{a[NR]=$1} END{if(NR) printf "%.1f", a[int((NR+1)/2)]}')
sw=$(grep "submissions prepared by a thread of ours" /tmp/ch.$$ | sed 's/.*that thread worked \([0-9.]*\) ms.*/\1/' | avg)
tw=$(grep "submissions prepared by a thread of ours" /tmp/ch.$$ | sed 's/.*waited 0.0 ms for room in the line, \([0-9.]*\) ms at presents.*/\1/' | avg)
st=$(grep "preparing per frame, the submitting thread" /tmp/ch.$$ | sed 's/.*thread: \([0-9.]*\) ms in its submissions: \([0-9.]*\) asking the write watch.* in the lists. steps (refreshes \([0-9.]*\) in [0-9.]* flushes of \([0-9]*\),.*, \([0-9.]*\) for copies in the card.s memory.*/\1 \2 \3 \4 \5/' | awk '{a+=$1;b+=$2;c+=$3;d+=$4;e+=$5;n++} END{if(n) printf "subs %.1f | write watch %.1f | refreshes %.1f (%.0f reqs) | card copies %.1f", a/n,b/n,c/n,d/n,e/n}')
tr=$(grep "list calls translated by threads of ours" /tmp/ch.$$ | sed 's/.*: [0-9]* in \([0-9.]*\) ms.*/\1/' | avg)
se=$(grep "bytes of submissions' own sent up" /tmp/ch.$$ | sed 's/.*frame (VICTORY_SEND_OWN): \([0-9.]*\) MB.*/\1/' | avg)
echo "$d"
echo "  frame median $fm ms | submit thread worked $sw ms | title waited at presents $tw ms | translators $tr ms CPU | sent $se MB"
echo "  submitting: $st"
grep -E "twins? of the title's" /tmp/ch.$$ | tail -1 | sed 's/.*per frame: /  twin: /'
rm -f /tmp/ch.$$
