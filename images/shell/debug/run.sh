#!/usr/bin/env bash
# TEMPORARY: writes a large file until the machine hangs, then shows its threads.
docker build -q -f images/shell/runtimes/Dockerfile --target kernel -t kernel-stage images/shell
docker run --rm kernel-stage cat /src/build/bashkit_qemu-x86_64.dbg > k.dbg
which gdb || sudo apt-get install -y gdb
head -c 120000000 /dev/zero > z
for n in 1 2 3 4 5 6 7 8; do
  d=$PWD/d$n; mkdir "$d"; chmod 777 "$d"; touch "$d/debug"
  docker run --rm -i --name "w$n" --runtime vm -v "$d:/d" bashkit-shell sh -c 'cat > /d/f' < z & p=$!
  last=-1
  while sleep 2; kill -0 $p 2>/dev/null; do
    now=$(stat -c %s "$d/f" 2>/dev/null || echo 0)
    if [ "$now" = "$last" ] && [ "$now" != 120000000 ]; then
      echo "=== run $n hangs at $now"
      sudo timeout 60 python3 images/shell/debug/mon.py "$d/mon"
      sudo timeout 60 gdb -batch -ex "set architecture i386:x86-64" -ex "target remote $d/gdb" -x images/shell/debug/threads.py -ex detach k.dbg 2>&1
      for t in /proc/$(pgrep -f -- '-accel [k]vm' | tail -1)/task/*; do echo "$t $(cat "$t/comm") $(sudo cat "$t/wchan") $(awk '{print $14, $15}' "$t/stat")"; done
      sleep 1; echo "after gdb: $(stat -c %s "$d/f")"
      docker rm -f "w$n"; exit
    fi
    last=$now
  done
  echo "run $n: $(stat -c %s "$d/f")"
done
