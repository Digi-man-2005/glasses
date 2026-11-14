#!/bin/bash
# Soak test: simulator + glassesd + compositor (preview window, FAKE capture, a ticker updating a card every second),
# sampling memory, threads and open handles of each process once a minute into a CSV. Uses a temporary config
# directory only (never your real one) and synthetic capture only (never your screen).
#   tools/soak.sh [seconds] [outdir]      default: 7800 s (2 h 10 min)
set -u
cd "$(dirname "$0")/.."
SECS=${1:-7800}
OUT=${2:-$(mktemp -d)}
mkdir -p "$OUT"
export GLASSES_CONFIG_DIR="$OUT/cfg"; mkdir -p "$GLASSES_CONFIG_DIR"
export GLASSES_PORT=47891
R=target/release
printf '[api]\nport = %s\n[display]\nbackend = "none"\n[device]\nsim_addr = "127.0.0.1:47890"\nstart_mode = "work"\n' "$GLASSES_PORT" > "$OUT/g.toml"
( sleep $((SECS + 60)) | $R/glasses-sim --port 47890 > "$OUT/sim.log" 2>&1 ) &
SIMSUB=$!
sleep 1
$R/glassesd --config "$OUT/g.toml" > "$OUT/glassesd.log" 2>&1 &
D=$!
sleep 3
$R/glasses-compositor --preview --fake-capture --scale 0.25 --port "$GLASSES_PORT" --token-file "$GLASSES_CONFIG_DIR/token" > "$OUT/compositor.log" 2>&1 &
C=$!
sleep 4
$R/glassesctl source 0 display:0 >/dev/null
$R/glassesctl layout two >/dev/null
$R/glassesctl source 1 display:1 >/dev/null
SIM=$(pgrep -f "glasses-sim --port 47890" | head -1)
echo "t_s,proc,rss_kb,threads,handles" > "$OUT/samples.csv"
START=$(date +%s)
n=0
while :; do
  now=$(date +%s); t=$((now - START))
  [ $t -ge $SECS ] && break
  # the ticker: a card whose text changes every second (same id = update in place), plus a toast every 10 s
  $R/glassesctl card "Ticker" "tick $n: $(date +%T)" --id ticker >/dev/null 2>&1
  [ $((n % 10)) -eq 0 ] && $R/glassesctl notify "toast $n" >/dev/null 2>&1
  if [ $((n % 60)) -eq 0 ]; then
    for p in "sim:$SIM" "glassesd:$D" "compositor:$C"; do
      name=${p%%:*}; pid=${p##*:}
      [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null || { echo "$t,$name,DEAD,," >> "$OUT/samples.csv"; continue; }
      rss=$(ps -o rss= -p "$pid" | tr -d ' ')
      thr=$(ps -M -p "$pid" 2>/dev/null | tail -n +2 | wc -l | tr -d ' ')
      fds=$(lsof -p "$pid" 2>/dev/null | tail -n +2 | wc -l | tr -d ' ')
      echo "$t,$name,$rss,$thr,$fds" >> "$OUT/samples.csv"
    done
  fi
  n=$((n + 1))
  sleep 1
done
$R/glassesctl status > "$OUT/final_status.json" 2>&1
kill $C $D 2>/dev/null; kill $SIM $SIMSUB 2>/dev/null
echo "done: $OUT/samples.csv"
