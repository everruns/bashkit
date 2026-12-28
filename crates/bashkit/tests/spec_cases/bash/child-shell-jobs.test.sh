# Job lists, process ids and variables of child shells (#3251)
# Expected output recorded from bash 5.2.21.

### a_subshell_has_no_jobs_to_wait_for
(exit 3) & p=$!; (wait; echo "in $?"); x=$(wait; echo "sub $?"); echo "$x"; wait $p; echo "out $?"
### expect
in 0
sub 0
out 3
### end

### waiting_for_the_parents_job_fails
(exit 3) & p=$!; (wait $p; echo "in $?") 2>&1 | sed 's/pid [0-9]*/pid N/;s/^.*line [0-9]*: //'; wait $p; echo "out $?"
### expect
wait: pid N is not a child of this shell
in 127
out 3
### end

### a_subshell_can_kill_the_parents_job
sleep 5 & p=$!; (kill $p; echo "kill $?"); wait $p; echo "out $?"
### expect
kill 0
out 143
### end

### a_new_bash_has_no_jobs
sleep 0.1 & bash -c 'jobs; echo "[$!]"'; wait; echo done
### expect
[]
done
### end

### a_job_of_a_subshell_is_its_own
(exit 5) & p=$!; ( (exit 6) & wait $!; echo "in $?"; jobs | wc -l ); wait $p; echo "out $?"
### expect
in 6
0
out 5
### end

### many_jobs_in_subshells
for i in {1..60}; do ( (exit 3) & wait $!; [ $? = 3 ] || echo bad $i ); done; (exit 4) & wait $!; echo $?
### expect
4
### end

### deep_subshells_wait_for_their_own_job
( ( ( (exit 7) & wait $!; echo $?; wait; echo $? ) ) )
### expect
7
0
### end

### bashpid_and_ppid
( [ $BASHPID = $$ ] && echo same || echo diff ); a=$$; bash -c "[ \$\$ = $a ] && echo same || echo diff; [ \$PPID = $a ] && echo parent"; :
### expect
diff
diff
parent
### end

### shell_variables_are_set
bash -c 'echo ${PPID+p} ${UID+u} ${EUID+e} ${GROUPS+g} $OPTERR ${#DIRSTACK[@]}'
### expect
p u e g 1 1
### end

### dirstack_follows_cd
cd /tmp; pushd / > /dev/null; echo ${DIRSTACK[@]}; popd > /dev/null; echo ${DIRSTACK[@]}; (cd /; echo ${DIRSTACK[0]}); echo ${DIRSTACK[0]}
### expect
/ /tmp
/tmp
/
/tmp
### end

### kill_own_bashpid
( kill $BASHPID; echo no ); echo $?; bash -c 'kill $$; echo no'; echo $?
### expect
143
143
### end
