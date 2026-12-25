### sed_consumes_the_input_it_loads
printf '1\n2\n3\n' | { sed -n 1p; cat; }
### expect
1
### end

### awk_consumes_remaining_loop_input
printf '1\n2\n3\n' | while read l; do awk '{print "awk", $0}'; done
### expect
awk 2
awk 3
### end

### awk_begin_and_sed_file_leave_input_alone
echo data >file
echo kept | { awk 'BEGIN {print "start"}'; sed -n 1p file; cat; }
### expect
start
data
kept
### end

### dump_limit_leaves_suffix
echo hello | { od -An -c -N2 >/dev/null; cat; }
echo hello | { od -An -j 1 -N 2 >/dev/null; cat; }
### expect
llo
lo
### end

### closed_stdin_errors_only_for_readers
echo file >f
cat f <&-
cat <&- 2>/dev/null; echo cat=$?
grep pattern <&- 2>/dev/null; echo grep=$?
sed p <&- 2>/dev/null; echo sed=$?
iconv -f utf-8 -t utf-8 <&- 2>/dev/null; echo iconv=$?
cat <&- < f
### expect
file
cat=1
grep=2
sed=4
iconv=1
file
### end

### persistent_closed_stdin_can_be_reopened
echo data >f
exec 0<&-
cat 2>/dev/null; echo closed=$?
exec <f
cat
### expect
closed=1
data
### end
