### bash_builtin_stdin_pipe_to_script
# echo | bash script.sh should forward stdin
echo 'echo "got: $(cat)"' > /tmp/stdin_test.sh
echo "hello" | bash /tmp/stdin_test.sh
### expect
got: hello
### end

### bash_builtin_stdin_pipe_to_c
# echo | bash -c 'cat' should forward stdin
echo "piped" | bash -c 'cat'
### expect
piped
### end

### bash_builtin_stdin_read
# echo | bash script.sh with read builtin
echo 'read -r line; echo "line: $line"' > /tmp/read_test.sh
echo "test input" | bash /tmp/read_test.sh
### expect
line: test input
### end

### empty_pipe_is_stdin_at_eof_for_compound_commands
printf '' | { wc -l; }
f() { wc -l; }; printf '' | f
### expect
0
0
### end

### bash_stdin_read_takes_a_line_with_a_here_document
# What was the body of it is commands then
bash 2>/dev/null <<'SCRIPT'
read a
cat <<E
echo body
E
echo "a=$a"
SCRIPT
### expect
body
a=cat <<E
### end

### bash_stdin_read_after_a_here_document_takes_the_line_after_it
# The body is data of the here-document, for `read` and as commands
bash 2>/dev/null <<'SCRIPT'
cat <<E; read x
a << b
echo RUNS
E
data
echo "x=$x"
SCRIPT
### expect
a << b
echo RUNS
x=data
### end
