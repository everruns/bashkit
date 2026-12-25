### xxd_plain
### bash_diff: xxd not available in all CI environments
# xxd -p outputs plain hex
printf 'Hi' | xxd -p
### expect
4869
### end

### xxd_basic
# xxd basic output with offset and ASCII
printf 'AB' | xxd
### expect
00000000: 4142                                     AB
### end

### od_hex
# od hex output
printf 'AB' | od -t x1
### expect
0000000 41 42
0000002
### end

### hexdump_canonical
# hexdump -C canonical display
printf 'Hi' | hexdump -C
### expect
00000000  48 69                                             |Hi|
00000002
### end

### hexdump_format
printf 'AAB' | hexdump -v -e '1/1 "%02x"'
echo
printf ABC | hexdump -e '1/2 "%04x\n"'
printf ABCD | hexdump -e '"%04_ax " 2/1 "%3u " "\n"'
printf AAA | hexdump -e '1/1 "%_p\n"'
### expect
414142
4241
0043
0000  65  66
0002  67  68
A
*
### end

### hexdump_invalid_integer_size_and_conversion
printf A | hexdump -e '1/3 "%x"' 2>/dev/null; echo $?
printf A | hexdump -e '1/1 "%z"' 2>/dev/null; echo $?
### expect
1
1
### end

### hexdump_rejects_invalid_dimensions
### bash_diff: Bashkit caps repetitions at 4096 and rejects explicit zero sizes. util-linux accepts both.
printf A | hexdump -e '4097/1 "%x"' 2>/dev/null; echo $?
printf A | hexdump -e '1/0 "%x"' 2>/dev/null; echo $?
### expect
1
1
### end
