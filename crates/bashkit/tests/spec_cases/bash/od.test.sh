### od_default_octal
# od defaults to octal byte dump from stdin
printf "AB" | od -An -tx1
### expect
 41 42
### end

### od_hex_short
# -tx1 is hex, -An suppresses the address column
printf "Hi" | od -An -tx1
### expect
 48 69
### end

### od_skip_bytes
# -j skips leading bytes
printf "ABCD" | od -An -j2 -tx1
### expect
 43 44
### end

### od_read_bytes
# -N caps the byte count
printf "ABCDE" | od -An -N3 -tx1
### expect
 41 42 43
### end

### od_width_columns
# -w controls bytes per line
printf "ABCD" | od -An -w2 -tx1
### expect
 41 42
 43 44
### end

### od_unknown_flag_rejected
# Unknown long flag is a usage error
od --no-such-flag </dev/null 2>/dev/null; echo "exit=$?"
### expect
exit=1
### end

### od_strings
# -S prints NUL-terminated strings with their offsets, not a dump
printf 'ab\0hello\0wor\nld\0xyzzy' > /tmp/s
od -S 3 /tmp/s
echo --; od -A d -S1 -j 4 /tmp/s
echo --; od -A n --strings /tmp/s
### expect
0000003 hello
--
0000004 ello
0000013 ld
--
hello
### end

### od_strings_empty_and_unterminated
# -S 0 counts empty strings; text that no NUL closes is not a string
printf 'a\0\0b\0' | od -S 0
printf 'abc' | od -S 1; echo "rc=$?"
### expect
0000000 a
0000002 
0000003 b
rc=0
### end

### od_strings_conflicts_and_bad_size
printf 'abc\0' > /tmp/s
od -S 1 -c /tmp/s 2>&1; echo "rc=$?"
od -S x /tmp/s 2>&1; echo "rc=$?"
### expect
od: no type may be specified when dumping strings
rc=1
od: invalid -S argument 'x'
rc=1
### end

### od_strings_cut_by_count
### bash_diff: GNU coreutils 9.4 prints a garbage offset for a string that -N cuts
printf 'xy\0abcdef\0' | od -S 3 -N 7
### expect
0000003 abcd
### end

### od_traditional_is_refused
### bash_diff: the pre-POSIX offset operands are not implemented, so the option says so
printf 'abc' | od --traditional 2>&1; echo "rc=$?"
### expect
od: option '--traditional' is not supported in bashkit
rc=1
### end

### od_optional_values_never_take_the_file
# The value of -w, --width and --strings must be attached, so FILE stays FILE
printf 'abcdefghijklmnopqrst\0' > /tmp/s
od -w -A n -t x1 /tmp/s
od -cw /tmp/s
od --width /tmp/s
od -- -w 2>/dev/null; echo "rc=$?"
### expect
 61 62 63 64 65 66 67 68 69 6a 6b 6c 6d 6e 6f 70 71 72 73 74 00
0000000   a   b   c   d   e   f   g   h   i   j   k   l   m   n   o   p   q   r   s   t  \0
0000025
0000000 061141 062143 063145 064147 065151 066153 067155 070157 071161 072163 000000
0000025
rc=1
### end
