# Input files, operands and the part of its input a command takes: recorded
# from bash 5.2 with GNU coreutils 9.4, sed 4.9, gawk, bzip2 and patch.

### comm_reports_unsorted_input
cd "$(mktemp -d)"
printf 'b\na\n' > u; printf 'a\nb\n' > s; printf 'a\nc\nb\nd\n' > m; printf 'a\nb\nc\nd\n' > t
for args in 'u s' 's u' 'm t' 't m' 'u u' 'm m' 'u /dev/null' '/dev/null u' '--check-order u u' '--check-order m m' '--nocheck-order u s' '-12 m t' '--total u s' '--check-order s s'; do
  echo "== $args"; comm $args 2>err; echo "status $?"; cat err
done
### expect
== u s
	a
		b
a
status 1
comm: file 1 is not in sorted order
comm: input is not in sorted order
== s u
a
		b
	a
status 1
comm: file 2 is not in sorted order
comm: input is not in sorted order
== m t
		a
	b
		c
b
		d
status 1
comm: file 1 is not in sorted order
comm: input is not in sorted order
== t m
		a
b
		c
	b
		d
status 1
comm: file 2 is not in sorted order
comm: input is not in sorted order
== u u
		b
		a
status 0
== m m
		a
		c
		b
		d
status 0
== u /dev/null
b
a
status 1
comm: file 1 is not in sorted order
comm: input is not in sorted order
== /dev/null u
	b
	a
status 1
comm: file 2 is not in sorted order
comm: input is not in sorted order
== --check-order u u
		b
status 1
comm: file 1 is not in sorted order
== --check-order m m
		a
		c
status 1
comm: file 1 is not in sorted order
== --nocheck-order u s
	a
		b
a
status 0
== -12 m t
a
c
d
status 1
comm: file 1 is not in sorted order
comm: input is not in sorted order
== --total u s
	a
		b
a
1	1	1	total
status 1
comm: file 1 is not in sorted order
comm: input is not in sorted order
== --check-order s s
		a
		b
status 0
### end

### join_reports_unsorted_input
cd "$(mktemp -d)"
printf 'b 1\na 2\n' > u; printf 'a x\nb y\n' > s; printf 'a\nc\nb\nd\n' > m; printf 'a\nb\nc\nd\n' > t; printf 'c\n' > c
for args in 'u s' 's u' 'm t' 't m' 'u u' 'u c' 'c u' 'u /dev/null' '--check-order u /dev/null' '--check-order u u' '--check-order s s' '--nocheck-order u s' '-a1 u s' '-a2 u s' '-v1 m t' '--header m t' '--header u u' '-i u s' '-2 2 u s'; do
  echo "== $args"; join $args 2>err; echo "status $?"; cat err
done
### expect
== u s
b 1 y
status 1
join: u:2: is not sorted: a 2
join: input is not in sorted order
== s u
b y 1
status 1
join: u:2: is not sorted: a 2
join: input is not in sorted order
== m t
a
c
d
status 1
join: m:3: is not sorted: b
join: input is not in sorted order
== t m
a
c
d
status 1
join: m:3: is not sorted: b
join: input is not in sorted order
== u u
b 1 1
a 2 2
status 0
== u c
status 0
== c u
status 0
== u /dev/null
status 0
== --check-order u /dev/null
status 1
join: u:2: is not sorted: a 2
== --check-order u u
status 1
join: u:2: is not sorted: a 2
== --check-order s s
a x x
b y y
status 0
== --nocheck-order u s
b 1 y
status 0
== -a1 u s
b 1 y
a 2
status 1
join: u:2: is not sorted: a 2
join: input is not in sorted order
== -a2 u s
a x
b 1 y
status 1
join: u:2: is not sorted: a 2
join: input is not in sorted order
== -v1 m t
b
status 1
join: m:3: is not sorted: b
join: input is not in sorted order
== --header m t
a
c
d
status 1
join: m:3: is not sorted: b
join: input is not in sorted order
== --header u u
b 1 1
a 2 2
status 0
== -i u s
b 1 y
status 1
join: u:2: is not sorted: a 2
join: input is not in sorted order
== -2 2 u s
status 0
### end

### join_reads_unsorted_stdin
cd "$(mktemp -d)"
printf 'a\n' > a.txt; printf 'b\na\n' | join - a.txt 2>&1; echo $?
### expect
join: -:2: is not sorted: a
join: input is not in sorted order
1
### end

### date_file_prints_each_line
cd "$(mktemp -d)"
printf '2020-01-01\n2021-02-03 04:05\n' > f
date -u -f f +%s; echo $?; date -u --file=f; date -u -f - +%F < f; date -uf f -I; date -u -R -f f
### expect
1577836800
1612325100
0
Wed Jan  1 00:00:00 UTC 2020
Wed Feb  3 04:05:00 UTC 2021
2020-01-01
2021-02-03
2020-01-01
2021-02-03
Wed, 01 Jan 2020 00:00:00 +0000
Wed, 03 Feb 2021 04:05:00 +0000
### end

### date_file_goes_on_after_a_bad_line
cd "$(mktemp -d)"
printf '2020-01-01\nfoo\n2021-02-03\n' > f; date -u -f f +%F 2>err; echo $?; wc -l < err
### expect
2020-01-01
2021-02-03
1
1
### end

### date_file_errors
cd "$(mktemp -d)"
date -f nofile; echo $?; : > f; date -f f; echo $?
date -f f -d now; echo $?; date -r f -d now; echo $?
### expect
1
0
1
1
### end

### patch_file_operands
cd "$(mktemp -d)"
printf 'b\na\n' > in; cp in in2; cp in in3
printf -- '--- in\n+++ in\n@@ -1,2 +1,2 @@\n-b\n+c\n a\n' > p
patch in p; cat in; patch -i p in2; cat in2; patch in3 < p; cat in3
patch in nofile; echo $?; patch in p extra; echo $?
### expect
patching file in
c
a
patching file in2
c
a
patching file in3
c
a
2
2
### end

### awk_appends_to_elements
cd "$(mktemp -d)"
seq 5 | awk '{a["x"] = a["x"] $0 ","; b[NR%2] = b[NR%2] $1; c[1,2] = c[1,2] a["x"]; d = d $0}
END {print a["x"], b[0], b[1], c[1,2], d}'
awk 'BEGIN {k = 1; a[1] = "x"; a[2] = "y"; a[k] = a[k] a[2]; a[k] = a[2] a[k]; a[k] = a[1+0] "z"; n[1] = 3; n[1] = n[1] 4; print a[1], n[1] + 1; a[k] = a[k] a[k]; print a[1], length(a)}'
### expect
1,2,3,4,5, 24 135 1,1,2,1,2,3,1,2,3,4,1,2,3,4,5, 12345
yxyz 35
yxyzyxyz 2
### end

### bzip2_shows_the_part_before_the_cut
cd "$(mktemp -d)"
for i in 1 2 3; do seq ${i}00000 ${i}99999; done > all; bzip2 -k all; head -c $(($(wc -c < all.bz2) * 3 / 4)) all.bz2 > cut.bz2
bzip2 -dc cut.bz2 2>/dev/null > part; echo $?; size=$(wc -c < part); echo $((size > 800000 && size < 2100000))
head -c "$size" all | cmp - part && echo same
bzip2 -dc < cut.bz2 2>/dev/null | cmp - part && echo same
bunzip2 -k cut.bz2 2>/dev/null; echo $?; ls cut*
(echo hi | bzip2; echo hi2 | bzip2; echo junk) > g.bz2; bzip2 -dc g.bz2 2>err; echo $?; test -s err && echo reported; bunzip2 g.bz2 2>err; echo $?; cat g
### expect
2
1
same
same
2
cut.bz2
hi
hi2
0
reported
0
hi
hi2
### end

### sed_and_grep_leave_shared_input
cd "$(mktemp -d)"
printf 'h\nc\na\nb\n' > f
{ sed 1q; sort; } < f; { sed -n 2q; cat; } < f; { grep -m1 c; cat; } < f; { grep -m 1 -A 1 h; echo -; cat; } < f
while read -r x; do sed 1q > /dev/null; echo "$x"; done < f
{ dd bs=1 count=2 status=none; cat; } < f
### expect
h
a
b
c
a
b
c
a
b
h
c
-
c
a
b
h
a
h
c
a
b
### end

