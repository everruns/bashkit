### mktemp_creates_file
# mktemp prints the path of a newly-created file under /tmp.
# Default template is `tmp.` + 10 random chars (matches the bashkit
# behaviour, divergent from GNU's 6-char default).
p=$(mktemp)
case "$p" in
  /tmp/tmp.??????????) echo ok ;;
  *) echo "bad: $p" ;;
esac
test -f "$p" && echo present
### expect
ok
present
### end

### mktemp_directory
# -d creates a directory rather than a file
p=$(mktemp -d)
test -d "$p" && echo dir
### expect
dir
### end

### mktemp_dry_run
# -u/--dry-run prints a name without creating it
p=$(mktemp -u)
test -e "$p" || echo absent
### expect
absent
### end

### mktemp_template_xxxxxx
# Custom template: trailing X's are replaced with random chars
p=$(mktemp /tmp/myXXXXXX)
case "$p" in
  /tmp/my??????) echo ok ;;
  *) echo "bad: $p" ;;
esac
### expect
ok
### end

### mktemp_unknown_flag_rejected
# Unknown long flag is a usage error
mktemp --no-such-flag 2>/dev/null; echo "exit=$?"
### expect
exit=1
### end

### mktemp_bare_tmpdir_with_template
# --tmpdir without a value still puts TEMPLATE in $TMPDIR or /tmp
unset TMPDIR; mkdir -p /tmp/y
case $(mktemp -u --tmpdir fooXXXX) in /tmp/foo????) echo ok;; *) echo bad;; esac
case $(TMPDIR=/tmp/y mktemp -u --tmpdir fooXXXX) in /tmp/y/foo????) echo ok;; *) echo bad;; esac
mktemp -u --tmpdir /a/fooXXXX 2>&1; echo "rc=$?"
### expect
ok
ok
mktemp: invalid template, '/a/fooXXXX'; with --tmpdir, it may not be absolute
rc=1
### end
