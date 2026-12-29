### timeout_basic
# Basic timeout with command that completes in time
timeout 5 echo hello
### expect
hello
### end

### timeout_exit_code_success
# Timeout preserves successful exit code
timeout 5 true
echo $?
### expect
0
### end

### timeout_exit_code_failure
# Timeout preserves failing exit code
timeout 5 false
echo $?
### expect
1
### end

### timeout_seconds_suffix
# Timeout with 's' suffix
timeout 5s echo hello
### expect
hello
### end

### timeout_minutes_suffix
# Timeout with 'm' suffix
timeout 1m echo hello
### expect
hello
### end

### timeout_no_duration
# Timeout without duration should error
timeout
echo exit: $?
### expect
exit: 125
### end

### timeout_no_command
# Timeout with duration but no command should error
timeout 5
echo exit: $?
### expect
exit: 125
### end

### timeout_invalid_duration
# Timeout with invalid duration should error
timeout abc echo hello
echo exit: $?
### expect
exit: 125
### end

### timeout_with_args
# Timeout passes arguments to command
timeout 5 echo one two three
### expect
one two three
### end

### timeout_preserve_status_option
# Timeout --preserve-status option (no effect when command completes)
timeout --preserve-status 5 echo hello
### expect
hello
### end

### timeout_with_pipeline_stdin
# Timeout passes stdin from pipeline to command
echo "input data" | timeout 5 cat
### expect
input data
### end

### timeout_expired
# Timeout that expires should return 124
# Note: Also tested in interpreter::tests::test_timeout_expires_deterministically with paused time
timeout 0.1 sleep 100
echo $?
### expect
124
### end

### timeout_leaves_the_script_on_stdin_alone
# What a child shell read before it was cut off, or `read` takes after that, is data and must not run
bash <<'Q'
timeout 0.05 bash -c 'read a; sleep 5'
echo DATA
timeout 0.05 bash -c 'sleep 5'
read x
echo DATA
echo "x=$x"
Q
### expect
x=echo DATA
### end

### timeout_cuts_off_interactive_shell
### bash_diff: `bash -i` ignores SIGTERM and stops when started from a terminal, so real bash waits here
### exit_code: 1
# The shell itself is still not interactive, and has its history
history -s keepme
timeout 0.05 bash -ic 'sleep 5' 2>/dev/null
history | grep -c keepme
echo "${nope?must be set}" 2>/dev/null
echo NOT REACHED
### expect
1
### end

### timeout_zero
### bash_diff: Bashkit timeout 0 times out immediately, real bash runs command with no timeout
# Timeout of 0 should timeout immediately
# Note: Also tested in interpreter::tests::test_timeout_zero_deterministically with paused time
timeout 0 sleep 1
echo $?
### expect
124
### end

### timeout_builtin_command
# Timeout with builtin command
timeout 5 printf "hello\n"
### expect
hello
### end

### timeout_with_variable
# Timeout with variable in command
msg="world"
timeout 5 echo hello $msg
### expect
hello world
### end

### timeout_nested
# Nested timeout commands
timeout 5 timeout 3 echo nested
### expect
nested
### end
