### readlink_canonicalize_f
# -f: canonicalize, all but last component must exist
mkdir -p /tmp/rl_f
touch /tmp/rl_f/file.txt
readlink -f /tmp/rl_f/file.txt
### expect
/tmp/rl_f/file.txt
### end

### readlink_canonicalize_missing_m
# -m: canonicalize without requiring components to exist
readlink -m /tmp/rl_missing/path
### expect
/tmp/rl_missing/path
### end

### readlink_canonicalize_existing_e
# -e: all components must exist
mkdir -p /tmp/rl_e
touch /tmp/rl_e/file.txt
readlink -e /tmp/rl_e/file.txt
### expect
/tmp/rl_e/file.txt
### end

### readlink_combined_short_flags
# Codegen-driven clap accepts combined short flags like -fn (-f + -n).
# We don't yet honor -n trailing-newline suppression, but parsing must
# not fail and -f's canonicalization must still apply.
mkdir -p /tmp/rl_fn
touch /tmp/rl_fn/file.txt
readlink -fn /tmp/rl_fn/file.txt
echo
### expect
/tmp/rl_fn/file.txt
### end

### readlink_long_form
# Long-form flag from generated args surface.
mkdir -p /tmp/rl_long
touch /tmp/rl_long/file.txt
readlink --canonicalize /tmp/rl_long/file.txt
### expect
/tmp/rl_long/file.txt
### end

### readlink_unknown_flag_rejected
# Unknown flag: GNU usage error, status 1.
readlink --bogus /tmp/whatever
echo "exit=$?"
### expect
exit=1
### end

### readlink_verbose_says_why
# Silent by default; -v reports, and the last of -q, -s and -v wins
mkdir -p /tmp/rl && cd /tmp/rl && touch f && ln -sf f l
readlink f nope; echo "rc=$?"
readlink -v l f nope f/x '' 2>&1; echo "rc=$?"
readlink -q -v nope 2>&1; readlink -v -s nope 2>&1; echo "rc=$?"
readlink -ve l nope 2>&1; echo "rc=$?"
### expect
rc=1
f
readlink: f: Invalid argument
readlink: nope: No such file or directory
readlink: f/x: Not a directory
readlink: '': No such file or directory
rc=1
readlink: nope: No such file or directory
rc=1
/tmp/rl/f
readlink: nope: No such file or directory
rc=1
### end
