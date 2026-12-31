#!/usr/bin/env bash
# Checks a built image the way a container's shell is used.
#   images/shell/test.sh IMAGE [docker run options]
# LARGE_INPUT is how many bytes "a large input" has.
set -uo pipefail
image=${1:?usage: test.sh IMAGE [docker run options]}
shift
options=("$@")
failed=0
tmp=$(mktemp -d)
names=()
cleanup() {
  [ ${#names[@]} -eq 0 ] || docker rm -f "${names[@]}" >/dev/null 2>&1
  docker rmi -f "$image-child" >/dev/null 2>&1
  rm -rf "$tmp"
}
trap cleanup EXIT

# check NAME EXPECTED ACTUAL
check() {
  if [ "$2" = "$3" ]; then
    echo "ok   $1"
  else
    printf 'FAIL %s\n  expected: %q\n  got:      %q\n' "$1" "$2" "$3"
    failed=1
  fi
}
run() { timeout 30 docker run --rm ${options[@]+"${options[@]}"} "$@" 2>&1; }

check "command" "hi" "$(run "$image" sh -c 'echo hi')"
check "exit code" "42" "$(run "$image" sh -c 'exit 42' >/dev/null; echo $?)"
check "options in a cluster" "1" "$(run "$image" sh -ec 'false; echo no'; echo $?)"
check "environment and directory" "bar /tmp" "$(run -e FOO=bar -w /tmp "$image" sh -c 'echo $FOO $PWD')"
check "user" "1000 /home/user" "$(run "$image" sh -c 'echo $(id -u) $HOME')"
check "piped input" "a b" "$(printf 'b\na\n' | run -i "$image" sh -c 'sort | xargs echo')"
check "script from input" "x one" "$(echo 'echo x $1' | run -i "$image" sh -s one)"
check "open input is not waited for" "done" \
  "$( (sleep 20 & echo $! >"$tmp/pid") | run -i "$image" sh -c 'echo done'; kill "$(cat "$tmp/pid")" 2>/dev/null)"
check "writes reach the container" "x" "$(run "$image" sh -c 'echo x > f; cat /home/user/f')"
check "read-only root" "1" "$(run --read-only "$image" sh -c '{ echo x > f; } 2>/dev/null; echo $?')"
check "no write outside the user's own" "1" "$(run "$image" sh -c '{ echo x > /bin/y; } 2>/dev/null; echo $?')"
check "nested shells" "a b c" "$(run "$image" sh -c 'echo $(/bin/sh -c "echo a") $(bash -c "echo b") $(/bin/bash -c "echo c")')"
check "the shell stays" "0" "$(run -u 0 "$image" sh -c 'rm -f /bin/sh; echo > /bin/sh' >/dev/null; run "$image" sh -c 'echo 0')"

check "a script as the command" "script a" "$(run "$image" sh -c \
  'printf "#!/bin/sh\necho script \$1\n" > s; chmod +x s; ./s a')"

mkdir "$tmp/vol" && chmod 777 "$tmp/vol" && echo from-host >"$tmp/vol/in" && chmod 666 "$tmp/vol/in"
run -v "$tmp/vol:/work" -w /work "$image" sh -c 'tr a-z A-Z < in > out'
check "volume" "FROM-HOST" "$(cat "$tmp/vol/out" 2>/dev/null)"

check "write to a file that is a mount" "new" \
  "$(run -v "$tmp/vol/in:/in" "$image" sh -c 'echo new > /in; cat /in')"
echo from-host >"$tmp/vol/in"
large=${LARGE_INPUT:-120000000}
check "a large input" "$large" "$(head -c "$large" /dev/zero | run -i "$image" sh -c 'cat > f; wc -c < f')"

cat >"$tmp/Dockerfile" <<EOF
FROM $image
COPY vol/in data
RUN wc -l < data > count
RUN ["/bin/sh", "-ec", "printf '#!/bin/sh\\necho script \$1\\n' > s; chmod +x s"]
CMD ./s \$(cat count)
EOF
# `docker build` takes no --runtime.
if [[ " ${options[*]-} " != *" --runtime "* ]]; then
  docker build -q -t "$image-child" "$tmp" >/dev/null
  check "Dockerfile RUN and CMD" "script 1" "$(run "$image-child")"
fi

id=$(docker run -d ${options[@]+"${options[@]}"} "$image" sh -c 'echo up; sleep 60'); names+=("$id"); sleep 1
start=$SECONDS; docker stop "$id" >/dev/null
check "docker stop is quick" "yes 143" \
  "$([ $((SECONDS - start)) -lt 5 ] && echo yes) $(docker inspect -f '{{.State.ExitCode}}' "$id")"

id=$(docker run -dit ${options[@]+"${options[@]}"} "$image"); names+=("$id"); sleep 1
check "docker exec beside a prompt" "/home/user" "$(docker exec "$id" sh -c pwd)"
# A log holds whole lines, so a prompt needs a terminal that is read.
check "prompt" "42" "$( (sleep 2; echo "echo \$((6*7))"; sleep 1; echo exit) |
  timeout 30 script -qec "docker run -it --rm ${options[*]-} $image" /dev/null | tr -d "\r" | grep -x 42)"

check "one file" "bin/bash bin/sh" \
  "$(docker create "$image" | tee "$tmp/c" | xargs docker export | tar -t | grep -vE '/$|^(dev|etc|proc|sys)/|^\.dockerenv$' | sort | xargs)"
names+=("$(cat "$tmp/c")")
exit $failed
