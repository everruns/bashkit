### find_exec_inherits_pipe
touch a
echo in | find a -exec cat \;
### expect
in
### end

### find_exec_shares_one_redirect_across_matches
touch a b
printf 'one\ntwo\n' >input
find a b -exec bash -c 'read -r x; echo "$x"' \; <input
### expect
one
two
### end

### find_exec_batch_leaves_unused_input
touch a b
printf 'one\ntwo\n' | { find a b -exec bash -c 'read -r x; echo "$x"' bash {} +; echo left; cat; }
### expect
one
left
two
### end
