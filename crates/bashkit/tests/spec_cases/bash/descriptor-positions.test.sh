# Each open descriptor has its own position in the file (#3251)
# Expected output recorded from bash 5.2.21.

### two_descriptors_overwrite_each_other
exec 3>&1 4>&2; exec > log 2> log; echo aaaa; echo b >&2; echo c; exec >&3 2>&4; cat log
### expect
b
aa
c
### end

### copies_share_a_position
exec 3>&1 4>&2; exec > log 2>&1; echo aaaa; echo b >&2; exec >&3 2>&4; cat log; exec 5> h 6>&5; echo x >&5; echo y >&6; exec 5>&-; echo z >&6; cat h
### expect
aaaa
b
x
y
z
### end

### read_and_write
echo 123456 > f; exec 5<> f; echo ab >&5; cat f; exec 5>&-; exec 5<> f; read -n 2 x <&5; echo Z >&5; cat f; echo "[$x]"; exec 5>&-
### expect
ab
456
abZ
56
[ab]
### end

### read_to_the_end_then_write
echo 123456 > f; exec 5<> f; read y <&5; echo new >&5; cat f
### expect
123456
new
### end

### a_child_shell_moves_the_position
exec 5> h; (echo sub >&5); echo top >&5; { echo job >&5; } & wait; echo end >&5; cat h
### expect
sub
top
job
end
### end

### append_goes_to_the_end
exec 5> h 6>> h; echo x >&5; echo yy >&6; echo z >&5; cat h
### expect
x
z

### end

### writing_past_the_end_leaves_a_hole
exec 5> f; echo long >&5; echo hi > f; echo x >&5; tr '\0' . < f
### expect
hi
..x
### end

### many_writes_inside_a_larger_file
printf 'x%.0s' {1..8000} > f; exec 5<> f; for i in {1..400}; do echo -n ab >&5; done; wc -c < f; cut -c790-810 f
### expect
8000
babababababxxxxxxxxxx
### end
