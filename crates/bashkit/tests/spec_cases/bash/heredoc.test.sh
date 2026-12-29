### heredoc_basic
cat <<EOF
hello world
EOF
### expect
hello world
### end

### heredoc_variable
NAME=world
cat <<EOF
hello $NAME
EOF
### expect
hello world
### end

### heredoc_braced_variable
NAME=world
cat <<EOF
hello ${NAME}!
EOF
### expect
hello world!
### end

### heredoc_command_subst
cat <<EOF
$(echo hello from cmd)
EOF
### expect
hello from cmd
### end

### heredoc_arithmetic
cat <<EOF
result is $((2 + 3))
EOF
### expect
result is 5
### end

### heredoc_quoted_delimiter
NAME=world
cat <<'EOF'
hello $NAME
EOF
### expect
hello $NAME
### end

### heredoc_multiline
A=foo
B=bar
cat <<EOF
first: $A
second: $B
third: literal
EOF
### expect
first: foo
second: bar
third: literal
### end

### heredoc_to_file
cat > /tmp/heredoc_out.txt <<EOF
line one
line two
EOF
cat /tmp/heredoc_out.txt
### expect
line one
line two
### end

### heredoc_mixed_expansion
X=42
cat <<EOF
value: $X, cmd: $(echo hi), math: $((X * 2))
EOF
### expect
value: 42, cmd: hi, math: 84
### end

### heredoc_redirect_after
# cat <<EOF > file should write heredoc content to file, not stdout
cat <<EOF > /tmp/heredoc_redirect.txt
line one
line two
EOF
cat /tmp/heredoc_redirect.txt
### expect
line one
line two
### end

### heredoc_redirect_after_with_vars
# cat <<EOF > file with variable expansion
NAME=world
cat <<EOF > /tmp/heredoc_vars.txt
hello $NAME
EOF
cat /tmp/heredoc_vars.txt
### expect
hello world
### end

### heredoc_redirect_after_multiline
# cat <<EOF > file with multiline YAML-like content (issue #345)
mkdir -p /tmp/app
cat <<EOF > /tmp/app/config.yaml
app:
  name: myservice
  port: 8080
EOF
cat /tmp/app/config.yaml
### expect
app:
  name: myservice
  port: 8080
### end

### heredoc_tab_strip
# <<- strips leading tabs from content and delimiter
cat <<-EOF
	hello
	world
	EOF
### expect
hello
world
### end

### heredoc_lineno_after_body
# Commands after a here-document body keep their source line numbers
cat <<EOF | tr a-z A-Z
hi
EOF
echo $LINENO
cat <<EOF; echo same
b
EOF
echo $LINENO
### expect
HI
4
b
same
8
### end

### heredoc_alias_defined_on_the_heredoc_line
# An alias defined on a here-document's command line applies after the body
shopt -s expand_aliases
alias c='echo aliased'; cat <<EOF
body
EOF
c "next line"
echo end
### expect
body
aliased next line
end
### end

### heredoc_comment_with_a_quote_on_its_line
# A quote in a comment opens nothing: the body starts on the next line
cat <<E # don't
echo one
E
cat <<-"E" | cat # say "x
	echo two
	E
cat <<A; cat <<B;# `it's
echo three
A
echo four
B
eval 'cat <<E # "
echo five
E'
echo end
### expect
echo one
echo two
echo three
echo four
echo five
end
### end

### heredoc_comment_that_ends_in_a_backslash
# A backslash at the end of a comment does not join the next line
cat <<E # one \
echo body
E
cat <<E # two \
E
echo end
### expect
echo body
end
### end

### heredoc_nested_quotes_on_its_line
# A quote inside of $'...' or a substitution does not end the outer one
cat <<E; echo $'it\'s'
echo one
E
cat <<E; echo "$(echo "it's")"
echo two
E
cat <<E; echo "${x:-"it's"}"
echo three
E
cat <<E; echo "`echo "it's"`"
echo four
E
echo end
### expect
echo one
it's
echo two
it's
echo three
it's
echo four
it's
end
### end

### heredoc_line_that_goes_on_in_an_expansion
# The body starts after the line on which the command ends
cat <<E; echo $(echo a # it's
echo b) ${x:-c
d} `echo e
echo f` "${x:-`echo g`}"
echo body
E
cat <<E - <(echo a # it's
echo b)
echo body
E
echo $LINENO
### expect
echo body
a b c d e f g
echo body
a
b
11
### end

### heredoc_comment_and_alias
# The same when the here-document or the comment comes with an alias
shopt -s expand_aliases
alias h='cat <<E' i="cat <<E # don't"
h # don't
echo one
E
i
echo two
E
echo end
### expect
echo one
echo two
end
### end

### heredoc_hash_in_a_pattern_on_its_line
# `#` in the regex or the pattern of `[[ ]]` starts no comment
cat <<E; [[ '#' =~ ^(#|$) ]] && echo "a
b"
echo one
E
cat <<E; [[ x == !(a|#b) ]] && echo c \
  || echo no
echo two
E
echo end
### expect
echo one
a
b
echo two
c
end
### end

### heredoc_delimiter_before_a_continued_line
# `\` and a newline right after the delimiter are no part of it
cat <<A; cat <<"B"\
; echo c
a
A
b
B
cat <<A\
; echo c
a
A
echo $(cat <<\A\
B # )
a )
AB
)
echo end
### expect
a
b
c
a
c
a )
end
### end
