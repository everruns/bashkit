### ls_file_preserves_path
# ls with file arguments should preserve the full path in output
mkdir -p /tmp/lsdir
echo x > /tmp/lsdir/a.md
echo y > /tmp/lsdir/b.md
ls /tmp/lsdir/a.md /tmp/lsdir/b.md
### expect
/tmp/lsdir/a.md
/tmp/lsdir/b.md
### end

### ls_file_preserves_path_sorted_by_time
# ls -t with file arguments should preserve the full path in output
mkdir -p /tmp/lstdir
echo x > /tmp/lstdir/a.md
sleep 0.01
echo y > /tmp/lstdir/b.md
ls -t /tmp/lstdir/a.md /tmp/lstdir/b.md
### expect
/tmp/lstdir/b.md
/tmp/lstdir/a.md
### end

### ls_directory_shows_filenames_only
# ls on a directory should show filenames only, not full paths
mkdir -p /tmp/lsdironly
echo x > /tmp/lsdironly/file1.txt
echo y > /tmp/lsdironly/file2.txt
ls /tmp/lsdironly
### expect
file1.txt
file2.txt
### end

### ls_single_file_preserves_path
# ls with a single file argument should preserve the full path
mkdir -p /tmp/lssingle
echo x > /tmp/lssingle/test.txt
ls /tmp/lssingle/test.txt
### expect
/tmp/lssingle/test.txt
### end

### ls_classify_directory
# ls -F should append / to directories
mkdir -p /tmp/lsclass/subdir
echo x > /tmp/lsclass/file.txt
ls -F /tmp/lsclass
### expect
file.txt
subdir/
### end

### ls_classify_executable
# ls -F should append * to executable files
mkdir -p /tmp/lsexec
echo x > /tmp/lsexec/script.sh
chmod 755 /tmp/lsexec/script.sh
echo y > /tmp/lsexec/data.txt
ls -F /tmp/lsexec
### expect
data.txt
script.sh*
### end

### ls_classify_file_arg
# ls -F with file argument should append indicator
mkdir -p /tmp/lscf
mkdir -p /tmp/lscf/mydir
echo x > /tmp/lscf/normal.txt
ls -F /tmp/lscf/mydir /tmp/lscf/normal.txt
### expect
/tmp/lscf/normal.txt

/tmp/lscf/mydir:
### end

### ls_columns_basic
# ls -C should produce multi-column output
mkdir -p /tmp/lscol
touch /tmp/lscol/alpha /tmp/lscol/beta /tmp/lscol/delta /tmp/lscol/gamma
ls -C /tmp/lscol
### expect
alpha  beta  delta  gamma
### end

### ls_columns_with_classify
# ls -CF should combine classify and columns
mkdir -p /tmp/lscf2/subdir
touch /tmp/lscf2/file.txt
ls -CF /tmp/lscf2
### expect
file.txt  subdir/
### end

### ls_one_per_line_overrides_columns
# ls -1 should override -C (one per line)
mkdir -p /tmp/ls1c
touch /tmp/ls1c/aaa /tmp/ls1c/bbb /tmp/ls1c/ccc
ls -C1 /tmp/ls1c
### expect
aaa
bbb
ccc
### end

### ls_classify_long
### bash_diff: bashkit ls -l omits 'total' line
# ls -lF should append indicators in long format
mkdir -p /tmp/lslf
mkdir -p /tmp/lslf/sub
echo x > /tmp/lslf/file.txt
ls -lF /tmp/lslf | grep -v "^total" | awk '{print $NF}'
### expect
file.txt
sub/
### end

### ls_quote_name_short_flag
mkdir -p /tmp/lsqn
echo x > /tmp/lsqn/a.txt
ls -Q /tmp/lsqn 2>&1
echo "exit=$?"
### expect
"a.txt"
exit=0
### end

### ls_quoting_style_long_flag
mkdir -p /tmp/lsqs
echo x > /tmp/lsqs/a.txt
ls --quoting-style=shell /tmp/lsqs 2>&1
echo "exit=$?"
### expect
a.txt
exit=0
### end

### ls_quoting_style_locale_unsupported
### bash_diff: locale/clocale quoting (curly quotes) is not implemented.
mkdir -p /tmp/lsql
echo x > /tmp/lsql/a.txt
ls --quoting-style=locale /tmp/lsql 2>&1
echo "exit=$?"
### expect
ls: quoting style 'locale' not yet implemented in bashkit
exit=2
### end

### ls_group_directories_first_flag
### bash_diff: --group-directories-first parsed by clap but not implemented.
mkdir -p /tmp/lsgdf/sub
echo x > /tmp/lsgdf/file.txt
ls --group-directories-first /tmp/lsgdf 2>&1
echo "exit=$?"
### expect
ls: option(s) not yet implemented in bashkit: group-directories-first
exit=2
### end

### ls_reverse
mkdir -p /tmp/lscomp
touch /tmp/lscomp/a.txt /tmp/lscomp/b.txt /tmp/lscomp/c.txt
ls -r /tmp/lscomp
ls -lr /tmp/lscomp | grep -v "^total" | awk '{print $NF}'
### expect
c.txt
b.txt
a.txt
c.txt
b.txt
a.txt
### end

### ls_sort_by_size
mkdir -p /tmp/lssize
printf 1 > /tmp/lssize/small
printf 1234567890 > /tmp/lssize/big
printf 12345 > /tmp/lssize/mid2
printf 12345 > /tmp/lssize/mid1
ls -S /tmp/lssize
echo --
ls -Sr /tmp/lssize
### expect
big
mid1
mid2
small
--
small
mid2
mid1
big
### end

### ls_sort_by_time_reversed
mkdir -p /tmp/lsltr
touch -d '2026-01-02' /tmp/lsltr/middle
touch -d '2026-01-01' /tmp/lsltr/oldest
touch -d '2026-01-03' /tmp/lsltr/newest /tmp/lsltr/also-newest
ls -tr /tmp/lsltr
echo --
ls -t /tmp/lsltr
echo --
ls -ltr /tmp/lsltr | tail -n 1 | awk '{print $NF}'
### expect
oldest
middle
newest
also-newest
--
also-newest
newest
middle
oldest
--
also-newest
### end

### ls_sort_by_extension
mkdir -p /tmp/lsext
touch /tmp/lsext/b.txt /tmp/lsext/a.txt /tmp/lsext/z.c /tmp/lsext/Makefile /tmp/lsext/x.tar.gz /tmp/lsext/dot.
ls -X /tmp/lsext
### expect
Makefile
dot.
z.c
x.tar.gz
a.txt
b.txt
### end

### ls_last_sort_option_wins
mkdir -p /tmp/lslast
printf 123 > /tmp/lslast/a.z
printf 1 > /tmp/lslast/b.y
ls -SX /tmp/lslast
ls -XS /tmp/lslast
### expect
b.y
a.z
a.z
b.y
### end

### ls_operands_are_sorted
mkdir -p /tmp/lsops/d1 /tmp/lsops/d2
cd /tmp/lsops
printf 1 > x
printf 123 > y
ls y x
ls -S x y
ls -r d1 d2 x y
### expect
x
y
y
x
y
x

d2:

d1:
### end

### ls_unknown_flag_rejected
### bash_diff: clap-rendered diagnostic differs from GNU's "invalid option"
### bash_diff: wording, but exit code matches (2).
ls -z >/dev/null 2>&1
echo "exit=$?"
### expect
exit=2
### end

### ls_version
### bash_diff: bashkit reports its own version string (clap default)
ls --version | sed -E 's/^(ls) [0-9]+\.[0-9]+\.[0-9]+.*/\1 X.Y.Z/'
### expect
ls X.Y.Z
### end

### ls_escape_nongraphic
### skip_windows: `\` is a path separator in the VFS on Windows (L-FS-005)
# The VFS rejects control characters in names, so only spaces and
# backslashes need escaping here; control-char escapes are unit-tested.
mkdir -p /tmp/lse && cd /tmp/lse && touch 'a b' plain 'g\h'
ls -b
echo --
ls --escape | head -1
### expect
a\ b
g\\h
plain
--
a\ b
### end

### ls_quoting_styles
mkdir -p /tmp/lqs && cd /tmp/lqs && touch 'a b' "it's" x=1 '#a' a#b plain 'q"x'
ls -Q | tr '\n' '|'; echo
ls --quoting-style=c | head -1
ls --quoting-style=shell | tr '\n' '|'; echo
ls --quoting-style=shell-always | tr '\n' '|'; echo
ls -N | head -1
ls -Q -N | head -1
### expect
"#a"|"a b"|"a#b"|"it's"|"plain"|"q\"x"|"x=1"|
"#a"
'#a'|'a b'|a#b|"it's"|plain|'q"x'|'x=1'|
'#a'|'a b'|'a#b'|"it's"|'plain'|'q"x'|'x=1'|
#a
#a
### end

### ls_quoted_recursive_header
# GNU escapes entries but not headers under -b; other styles quote both.
mkdir -p '/tmp/lqh/d d' && touch '/tmp/lqh/d d/f g'
cd /tmp/lqh && ls -bR
ls -QR | tr '\n' '|'; echo
### expect
.:
d\ d

./d d:
f\ g
".":|"d d"||"./d d":|"f g"|
### end

### ls_last_size_option_wins
# `-h` overrides an earlier size option, also when given twice
cd /tmp && head -c 1500 /dev/zero > lsz
for o in "-h" "--si -h" "--block-size=1 -h" "--si --block-size=K -h" "-h -h" "--block-size=human-readable"; do
  ls -l $o lsz | grep -c ' 1\.5K '
done
### expect
1
1
1
1
1
1
### end

### ls_overriding_size_option_is_named
### bash_diff: --si and --block-size are not implemented and say so
touch /tmp/lsy
ls -l -h --si /tmp/lsy 2>&1; echo $?
ls -l -h --block-size=1 /tmp/lsy 2>&1 >/dev/null; echo $?
### expect
ls: option(s) not yet implemented in bashkit: si
2
ls: option(s) not yet implemented in bashkit: block-size
2
### end
