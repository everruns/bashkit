# Subshell EXIT traps (#3157): a forked context (pipeline stage, background
# job, process/command substitution, coproc) that sets an EXIT trap runs it
# when it ends. Expected output recorded from GNU bash 5.2.

### exit_trap_trap_echo_cleanup_exit_echo_body_cat
{ { trap 'echo cleanup' EXIT; echo body; } | cat
} 2>&1
### expect
body
cleanup
### end

### exit_trap_seq_1_2_trap_echo_cleanup_exit_cat
{ seq 1 2 | { trap 'echo cleanup' EXIT; cat; }
} 2>&1
### expect
1
2
cleanup
### end

### exit_trap_trap_echo_cleanup_exit_echo_body_exit_3_cat_echo_r
{ { trap 'echo cleanup' EXIT; echo body; exit 3; } | cat; echo "rc=${PIPESTATUS[0]}"
} 2>&1
### expect
body
cleanup
rc=3
### end

### exit_trap_f_trap_echo_cleanup_exit_echo_body_f_cat
{ f() { trap 'echo cleanup' EXIT; echo body; }; f | cat
} 2>&1
### expect
body
cleanup
### end

### exit_trap_trap_echo_cleanup_exit_cat_echo_after
{ trap 'echo cleanup' EXIT | cat; echo after
} 2>&1
### expect
cleanup
after
### end

### exit_trap_trap_echo_cleanup_exit_echo_body_wait
{ { trap 'echo cleanup' EXIT; echo body; } & wait
} 2>&1
### expect
body
cleanup
### end

### exit_trap_trap_echo_cleanup_exit_echo_body_wait_2
{ ( trap 'echo cleanup' EXIT; echo body ) & wait
} 2>&1
### expect
body
cleanup
### end

### exit_trap_f_trap_echo_cleanup_exit_echo_body_f_wait
{ f() { trap 'echo cleanup' EXIT; echo body; }; f & wait
} 2>&1
### expect
body
cleanup
### end

### exit_trap_trap_echo_cleanup_exit_wait_echo_after
{ trap 'echo cleanup' EXIT & wait; echo after
} 2>&1
### expect
cleanup
after
### end

### exit_trap_cat_trap_echo_cleanup_exit_echo_body
{ cat <( trap 'echo cleanup' EXIT; echo body )
} 2>&1
### expect
body
cleanup
### end

### exit_trap_coproc_trap_echo_cleanup_exit_echo_body_read_r_l_c
{ coproc { trap 'echo cleanup' EXIT; echo body; }; read -r l <&"${COPROC[0]}"; echo "$l"; wait
} 2>&1
### expect
body
### end

### exit_trap_bash_c_trap_echo_cleanup_exit_echo_body
{ bash -c "trap 'echo cleanup' EXIT; echo body"
} 2>&1
### expect
body
cleanup
### end

### exit_trap_x_trap_echo_cleanup_exit_echo_body_cat_echo_x
{ x=$( { trap 'echo cleanup' EXIT; echo body; } | cat ); echo "[$x]"
} 2>&1
### expect
[body
cleanup]
### end

### exit_trap_trap_echo_cleanup_exit_echo_body_trap_echo_c2_exit
{ { trap 'echo cleanup' EXIT; echo body; } | { trap 'echo c2' EXIT; cat; }
} 2>&1
### expect
body
cleanup
c2
### end

### exit_trap_trap_echo_parent_exit_trap_echo_child_exit_echo_bo
{ trap 'echo parent' EXIT; { trap 'echo child' EXIT; echo body; } | cat; echo after
} 2>&1
### expect
body
child
after
parent
### end

### exit_trap_trap_echo_same_exit_trap_echo_same_exit_echo_body_
{ trap 'echo same' EXIT; ( trap 'echo same' EXIT; echo body ); echo after
} 2>&1
### expect
body
same
after
same
### end

### exit_trap_trap_echo_parent_exit_echo_body_echo_after
{ trap 'echo parent' EXIT; ( echo body ); echo after
} 2>&1
### expect
body
after
parent
### end

### exit_trap_trap_echo_parent_exit_trap_exit_echo_body_echo_aft
{ trap 'echo parent' EXIT; ( trap - EXIT; echo body ); echo after
} 2>&1
### expect
body
after
parent
### end

### exit_trap_trap_echo_outer_exit_trap_echo_inner_exit_echo_bod
{ ( trap 'echo outer' EXIT; ( trap 'echo inner' EXIT; echo body ); echo mid )
} 2>&1
### expect
body
inner
mid
outer
### end

### exit_trap_trap_echo_cleanup_exit_false_cat_echo_pipestatus
{ { trap 'echo cleanup' EXIT; false; } | cat; echo "${PIPESTATUS[@]}"
} 2>&1
### expect
cleanup
1 0
### end

### exit_trap_trap_echo_cleanup_exit_7_exit_echo_body_echo_rc
{ ( trap 'echo cleanup; exit 7' EXIT; echo body ); echo "rc=$?"
} 2>&1
### expect
body
cleanup
rc=7
### end

### exit_trap_trap_echo_cleanup_exit_7_exit_echo_body_cat_echo_r
{ { trap 'echo cleanup; exit 7' EXIT; echo body; } | cat; echo "rc=${PIPESTATUS[0]}"
} 2>&1
### expect
body
cleanup
rc=7
### end

### exit_trap_trap_echo_rc_exit_exit_4_cat
{ { trap 'echo rc=$?' EXIT; exit 4; } | cat
} 2>&1
### expect
rc=4
### end

### exit_trap_trap_echo_rc_exit_exit_4
{ ( trap 'echo rc=$?' EXIT; exit 4 )
} 2>&1
### expect
rc=4
### end

### exit_trap_x_trap_echo_rc_exit_exit_4_echo_x
{ x=$(trap 'echo rc=$?' EXIT; exit 4); echo "$x"
} 2>&1
### expect
rc=4
### end

### exit_trap_trap_echo_err_2_echo_out_exit_echo_body_2_1_cat
{ { trap 'echo err >&2; echo out' EXIT; echo body; } 2>&1 | cat
} 2>&1
### expect
body
err
out
### end

### exit_trap_f_trap_echo_cleanup_exit_echo_body_x_f_echo_x
{ f() { trap 'echo cleanup' EXIT; echo body; }; x=$(f); echo "[$x]"
} 2>&1
### expect
[body
cleanup]
### end

### exit_trap_f_trap_echo_cleanup_exit_return_2_f_cat_echo_pipes
{ f() { trap 'echo cleanup' EXIT; return 2; }; f | cat; echo "${PIPESTATUS[0]}"
} 2>&1
### expect
cleanup
2
### end

### exit_trap_set_e_trap_echo_cleanup_exit_false_echo_no_cat_ech
{ set -e; { trap 'echo cleanup' EXIT; false; echo no; } | cat; echo after
} 2>&1
### expect
cleanup
after
### end

### exit_trap_set_e_trap_echo_cleanup_exit_false_echo_no_echo_rc
{ ( set -e; trap 'echo cleanup' EXIT; false; echo no ); echo "rc=$?"
} 2>&1
### expect
cleanup
rc=1
### end

### exit_trap_trap_echo_cleanup_exit_echo_body_cat_wait
{ { trap 'echo cleanup' EXIT; echo body; } > >(cat); wait
} 2>&1
### expect
body
cleanup
### end

### exit_trap_trap_echo_cleanup_exit_nope_boom_echo_rc
( trap 'echo cleanup' EXIT; : ${nope?boom} ); echo "rc=$?"
### expect
cleanup
rc=1
### end

### exit_trap_trap_echo_cleanup_exit_nope_boom_cat_echo_rc_pipes
{ trap 'echo cleanup' EXIT; : ${nope?boom}; } | cat; echo "rc=${PIPESTATUS[0]}"
### expect
cleanup
rc=1
### end

### exit_trap_timeout_5_bash_c_trap_echo_cleanup_exit_echo_body
{ timeout 5 bash -c "trap 'echo cleanup' EXIT; echo body"
} 2>&1
### expect
body
cleanup
### end

### exit_trap_trap_echo_t1_exit_trap_echo_t2_exit_echo_body_cat
{ { trap 'echo t1' EXIT; trap 'echo t2' EXIT; echo body; } | cat
} 2>&1
### expect
body
t2
### end

### exit_trap_for_i_in_1_do_trap_echo_cleanup_exit_echo_body_don
{ for i in 1; do trap 'echo cleanup' EXIT; echo body; done | cat
} 2>&1
### expect
body
### end

### exit_trap_while_read_l_do_trap_echo_cleanup_exit_echo_l_done
{ while read l; do trap 'echo cleanup' EXIT; echo $l; done < <(echo body) | cat
} 2>&1
### expect
body
### end

### exit_trap_if_true_then_trap_echo_cleanup_exit_echo_body_fi_c
{ if true; then trap 'echo cleanup' EXIT; echo body; fi | cat
} 2>&1
### expect
body
### end

### exit_trap_echo_hi_while_read_l_do_echo_l_done_trap_p_exit
{ echo hi | while read l; do echo $l; done; trap -p EXIT
} 2>&1
### expect
hi
### end

### exit_trap_trap_echo_cleanup_term_echo_body_cat_trap_p_term_e
{ { trap 'echo cleanup' TERM; echo body; } | cat; trap -p TERM; echo end
} 2>&1
### expect
body
end
### end
