# Counted groups inside counted groups (#3253)
# Expected output recorded from bash 5.2.21.

### in_a_condition
p=aaaaaaaaaa/bbbbbbbbbb/cccccccccc/; r='^([^/]{1,255}/){1,10}$'; [[ $p =~ $r ]]; echo "$? ${#BASH_REMATCH[@]} ${BASH_REMATCH[1]}"; [[ ${p}x =~ $r ]]; echo $?
### expect
0 2 cccccccccc/
1
### end

### with_other_classes
p=aaaaaaaaaa/bbbbbbbbbb/cccccccccc/; [[ $p =~ ^(.{1,255}/){1,10}$ ]]; echo $?; [[ $p =~ ^([[:alnum:]]{1,255}/){1,10}$ ]]; echo $?; [[ é$p =~ ^([^/]{1,255}/){1,4}$ ]]; echo $?
### expect
0
0
0
### end

### four_times_the_input
r='^([^/]{1,255}/){1,40}$'; p=; for i in {1..40}; do p+=$(printf 'x%.0s' {1..200})/; done; [[ $p =~ $r ]]; echo "$? ${#BASH_REMATCH[1]}"; [[ ${p}y/ =~ $r ]]; echo $?
### expect
0 201
1
### end

### too_many_repeats_is_an_error
[[ abc =~ a{1,40000} ]] 2> /dev/null; echo $?
### expect
2
### end
