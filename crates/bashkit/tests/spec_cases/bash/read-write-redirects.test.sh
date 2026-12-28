# `N<>file` on every kind of command, which once never ended
# Expected output recorded from bash 5.2.21.

### group
{ echo hi >&3; } 3<>f; cat f; { read -r x <&3; echo "[$x]"; echo new >&3; } 3<>f; cat f
### expect
hi
[hi]
hi
new
### end

### group_overwrites_what_follows
printf 'one\ntwo\n' > g; { read -r x <&3; echo XX >&3; } 3<>g; cat g
### expect
one
XX

### end

### function
f() { echo fn >&3; }; f 3<>h; cat h; g() { cat <&3; }; g 3<>h
### expect
fn
fn
### end

### simple_command
echo x 3<>f; ls; true 7<>g 8<>h; ls
### expect
x
f
f
g
h
### end

### stdout
printf 'abcdef\n' > f; echo x > g; cat g 1<>f; cat f; echo hi 1<>f; cat f; { echo 1; echo 2; } 1<>n; cat n; f() { echo fn; }; f 1<>f; cat f; seq 2 1<>g; cat g; echo e 2<>g >&2; cat g
### expect
x
cdef
hi
def
1
2
fn
def
1
2
e
2
### end

### subshell_and_two_descriptors
( echo sub >&4; echo 5 >&5 ) 4<>i 5<>j; cat i j
### expect
sub
5
### end

### if_for_while
echo l > g; if true; then echo c >&3; fi 3<>k 4<g; cat k; for i in 1 2; do echo $i >&3; done 3<>o; cat o; while read -r l <&3; do echo "l $l"; done 3<>g
### expect
c
1
2
l l
### end

### in_the_definition
echo a > g; g() { cat <&3; } 3<>g; g; g
### expect
a
a
### end

### in_a_function_that_calls_itself
f() { [ $1 = 0 ] && return; echo $1 >&3; f $(($1 - 1)) 3<>f$1; }; f 5 3<>f; cat f f5 f4 f3 f2; wc -c < f1
### expect
5
4
3
2
1
0
### end

### pipeline_and_job
echo a | cat 3<>f; { echo j >&3; } 3<>g & wait; cat g
### expect
a
j
### end
