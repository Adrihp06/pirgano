W=$HOME/.cache/pirgano-blood; V=$W/v; cd $(git rev-parse --show-toplevel)/tools/blood-prueba
exec 9> $HOME/.cache/pirgano-medicion.lock; flock 9
mine=$(pgrep -f "pirgano-blood/build-recorte2.sh" | head -1)
tree() { for c in $(pgrep -P $1); do echo $c; tree $c; done; }
kids=$(tree $mine); [ -n "$kids" ] && kill -STOP $mine $kids
end=$((SECONDS + 600))
while [ $SECONDS -lt $end ] && [ "$(cut -d. -f1 /proc/loadavg)" -ge 4 ]; do sleep 5; done
echo "start $(date +%T) load $(cat /proc/loadavg)"
python3 -I scripts/measure.py $W/launch $W/paginas $W/res/measure-$1.tsv rust-pirgano=$V/rust-pirgano rust-size=$V/rust-size rust-speed=$V/rust-speed rust-v3=$V/rust-v3 arena-speed=$V/arena-speed arena-v3=$V/arena-v3 blood-3=$V/blood-3 blood-z=$V/blood-z
echo "end $(date +%T) load $(cat /proc/loadavg)"
[ -n "$kids" ] && kill -CONT $kids $mine
