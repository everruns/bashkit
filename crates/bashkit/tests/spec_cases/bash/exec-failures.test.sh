# What the shell does after an `exec` that fails, and its descriptors (#3251)
# Expected output recorded from bash 5.2.21.

### a_missing_command_ends_the_shell
bash -c 'exec nosuch 2> /dev/null; echo no'; echo $?; bash -c 'exec /nonexist 2> /dev/null; echo no'; echo $?; bash -c 'exec /tmp 2> /dev/null; echo no'; echo $?
### expect
127
127
126
### end

### the_exit_trap_runs
bash -c 'trap "echo T \$?" EXIT; exec nosuch 2> /dev/null; echo no'; echo $?
### expect
T 127
127
### end

### execfail_goes_on
shopt -s execfail; exec nosuch 2> /dev/null; echo "here $?"; f() { exec nosuch || echo or; }; f 2> /dev/null
### expect
here 127
or
### end

### its_redirects_stay
bash -c 'shopt -s execfail; exec nosuch 2> /dev/null; echo z; echo err >&2; exec nosuch > out; echo y'; cat out
### expect
z
y
### end

### a_subshell_ends_alone
(exec nosuch) 2> /dev/null; echo $?; x=$(exec nosuch 2> /dev/null; echo in); echo "[$x] $?"
### expect
127
[] 127
### end

### exec_never_runs_a_function
echo() { printf fn; }; (exec echo hi); f() { :; }; (exec f) 2> /dev/null; printf '%s\n' $?
### expect
hi
127
### end

### a_redirect_that_fails_leaves_the_shell
( exec cat < miss; echo "a $?" ) 2> /dev/null; ( exec 3< miss; echo "b $?" ) 2> /dev/null; ( exec echo z > miss/x; echo "c $?" ) 2> /dev/null
### expect
a 1
b 1
c 1
### end

### redirects_are_the_commands
echo a > f; echo b > g; ( exec cat < f > o ); cat o; ( exec 3< g; exec cat <&3 ); ( exec sh -c 'echo x; echo y >&2' > o 2> e ); cat o e; ( exec sh -c 'cat <&4' 4< f )
### expect
a
b
x
y
a
### end

### here_documents_and_strings
( exec cat <<< "w $((1+1))" ); ( exec bash -c 'read a; echo "$a"; cat' <<EOF
one
two
EOF
); echo q > f; echo p | ( exec cat - f )
### expect
w 2
one
two
p
q
### end

### exec_reads_through_dev_fd
echo a > f; ( exec < /dev/fd/0; cat ) < f; ( exec 3< /dev/fd/0; cat <&3 ) < f; ( exec 4< f; exec < /dev/fd/4; cat )
### expect
a
a
a
### end

### side_effects_of_a_target_happen_once
echo a > f0; echo b > f1; i=0; exec 3< f$((i++)); echo $i; cat <&3; exec < f$((i++)); echo $i; cat
### expect
1
a
2
b
### end
