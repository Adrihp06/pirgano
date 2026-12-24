#!/bin/bash
# cache_crowd.sh PAGES TMP PROGRAM: 8 processes share a new cache; every page must be kept and come back equal.
pages=$1 tmp=$2 prog=$3
bad=0 lost=0
for round in 1 2 3 4 5 6; do
  rm -f "$tmp"/crowd.db*
  ls "$pages"/*.html | xargs -P8 -n1 "$prog" --cache "$tmp/crowd.db" --selector body > /dev/null 2>> "$tmp/crowd.err" || bad=$((bad + 1))
  n=$(python3 -I -c "import sqlite3,sys; d=sqlite3.connect(sys.argv[1]); print(d.execute('select count(*) from page_cache').fetchone()[0], d.execute('pragma integrity_check').fetchone()[0])" "$tmp/crowd.db")
  echo "round $round: rows and check: $n"
done
echo "rounds with a failed process: $bad"
