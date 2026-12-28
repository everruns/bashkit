# Quoting tests
# Inspired by Oils spec/quote.test.sh
# https://github.com/oilshell/oil/blob/master/spec/quote.test.sh

### quote_unquoted_words
# Unquoted words collapse whitespace
echo unquoted    words
### expect
unquoted words
### end

### quote_single_quoted
# Single-quoted preserves whitespace
echo 'single   quoted'
### expect
single   quoted
### end

### quote_two_single_parts
# Two single-quoted parts join
echo 'two single-quoted pa''rts in one token'
### expect
two single-quoted parts in one token
### end

### quote_unquoted_and_single
# Unquoted and single-quoted join
echo unquoted' and single-quoted'
### expect
unquoted and single-quoted
### end

### quote_newline_in_single
# newline inside single-quoted string
echo 'newline
inside single-quoted string'
### expect
newline
inside single-quoted string
### end

### quote_double_quoted
# Double-quoted preserves whitespace
echo "double   quoted"
### expect
double   quoted
### end

### quote_mix_in_one_word
# Mix of quotes in one word
echo unquoted'  single-quoted'"  double-quoted  "unquoted
### expect
unquoted  single-quoted  double-quoted  unquoted
### end

### quote_var_sub
# Var substitution in double quotes
FOO=bar
echo "==$FOO=="
### expect
==bar==
### end

### quote_var_sub_braces
# Var substitution with braces
FOO=bar
echo foo${FOO}
### expect
foobar
### end

### quote_var_sub_braces_quoted
# Var substitution with braces, quoted
FOO=bar
echo "foo${FOO}"
### expect
foobar
### end

### quote_var_length
# Var length in double quotes
FOO=bar
echo "foo${#FOO}"
### expect
foo3
### end

### quote_backslash_store_echo
# Storing backslashes and then echoing them
one='\'
two='\\'
echo "$one" "$two"
### expect
\ \\
### end

### quote_backslash_escapes
# Backslash escapes outside quotes
echo \$ \| \a \b \c \d \\
### expect
$ | a b c d \
### end

### quote_backslash_in_double
# Backslash escapes inside double quoted string
echo "\$ \\ \\ \p \q"
### expect
$ \ \ \p \q
### end

### quote_backslash_dollar_after_single_quote
# Escaped dollar in a double-quoted continuation remains literal, without leaking sentinels
printf '<%s>\n' 'x'"\$HOME"
### expect
<x$HOME>
### end

### quote_no_c_escape_in_double
# C-style backslash escapes NOT special in double quotes
echo "\a \b"
### expect
\a \b
### end

### quote_literal_dollar
# Literal $
echo $
### expect
$
### end

### quote_quoted_literal_dollar
# Quoted literal $
echo $ "$" $
### expect
$ $ $
### end

### quote_line_continuation
# Line continuation
echo foo\
$
### expect
foo$
### end

### quote_line_continuation_double
# Line continuation inside double quotes
echo "foo\
$"
### expect
foo$
### end

### quote_semicolon
# Semicolon separates commands
echo separated; echo by semi-colon
### expect
separated
by semi-colon
### end

### quote_no_tab_in_single
# No tab escapes within single quotes
echo 'a\tb'
### expect
a\tb
### end

### quote_dollar_single_basic
# $'' basic
echo $'foo'
### expect
foo
### end

### quote_dollar_single_quotes
# $'' with quotes
echo $'single \' double \"'
### expect
single ' double "
### end

### quote_dollar_single_newlines
# $'' with newlines
echo $'col1\ncol2\ncol3'
### expect
col1
col2
col3
### end

### quote_dollar_double_synonym
# $"" is a synonym for ""
echo $"foo"
x=x
echo $"foo $x"
### expect
foo
foo x
### end

### quote_dollar_single_hex
# $'' with hex escapes
echo $'\x41\x42\x43'
### expect
ABC
### end

### quote_dollar_single_octal
# $'' with octal escapes
echo $'\101\102\103'
### expect
ABC
### end

### quote_dollar_single_unicode_u
# $'' with \u unicode escape
echo $'\u0041\u0042'
### expect
AB
### end

### quote_dollar_single_unicode_U
# $'' with \U unicode escape
echo $'\U00000041\U00000042'
### expect
AB
### end

### quote_dollar_single_special
# $'' with special escapes
printf '%s' $'\a' | od -A n -t x1 | tr -d ' \n'
echo
printf '%s' $'\b' | od -A n -t x1 | tr -d ' \n'
echo
printf '%s' $'\t' | od -A n -t x1 | tr -d ' \n'
echo
printf '%s' $'\n' | od -A n -t x1 | tr -d ' \n'
echo
### expect
07
08
09
0a
### end

### quote_empty_string_preserved
# Empty string as argument is preserved when quoted
set -- "" "a" ""
echo $#
### expect
3
### end

### quote_nested_quotes_in_command_sub
# Nested quotes in command substitution
echo "$(echo "hello world")"
### expect
hello world
### end

### quote_backslash_newline_removed
# Backslash-newline is line continuation (removed)
echo he\
llo
### expect
hello
### end

### quote_single_quote_in_double
# Single quote inside double quotes
echo "it's"
### expect
it's
### end

### quote_double_in_single
# Double quote inside single quotes
echo 'say "hi"'
### expect
say "hi"
### end

### quote_ansi_c_concat_func_arg
# Issue #862: $'\n' concatenated in function argument position
show() { printf '%q\n' "$1"; }
show "a"$'\n'"b"
### expect
$'a\nb'
### end

### quote_ansi_c_tab_concat_func_arg
# $'\t' concatenated in function argument position
show() { printf '%q\n' "$1"; }
show "a"$'\t'"b"
### expect
$'a\tb'
### end

### quote_ansi_c_sole_arg
# $'\n' as sole function argument
show() { printf '%q\n' "$1"; }
show $'\n'
### expect
$'\n'
### end

### quote_ansi_c_at_start
# $'\n' at start of concatenation
show() { printf '%q\n' "$1"; }
show $'\n'"after"
### expect
$'\nafter'
### end

### quote_ansi_c_at_end
# $'\n' at end of concatenation
show() { printf '%q\n' "$1"; }
show "before"$'\n'
### expect
$'before\n'
### end

### quote_ansi_c_multiple_segments
# Multiple ANSI-C segments concatenated
show() { printf '%q\n' "$1"; }
show "a"$'\n'"b"$'\t'"c"
### expect
$'a\nb\tc'
### end

### quote_ansi_c_via_variable_baseline
# Baseline: ANSI-C via variable works
show() { printf '%q\n' "$1"; }
x="a"$'\n'"b"
show "${x}"
### expect
$'a\nb'
### end

### quote_backslash_escape_after_quoted_segment
# `'\''` (close, escaped quote, reopen) and other escapes right after a
# quoted segment.
echo 'a'\''b'
echo 'it'\''s' "x"\'
echo "a"\$HOME 'a'\$HOME
echo "a"\ b 'c'\ d
echo "g"\* 'h'\?
echo 'p'\"q
### expect
a'b
it's x'
a$HOME a$HOME
a b c d
g* h?
p"q
### end

### quote_nested_sh_c_quote_idiom
sh -c 'sh -c '\''echo deep'\'''
sh -c 'echo '\''one two'\'''
### expect
deep
one two
### end

### quote_backslash_newline_after_quoted_segment
echo 'a'\
'b'
### expect
ab
### end

### quote_single_then_double_quoted_expansion
# a single-quoted segment does not stop the double-quoted one after it
# from expanding
set -- p q
x="1  2"
c() { echo "$#:$(printf '[%s]' "$@")"; }
c ''"$@"
c 'a'"$1"
c '$HOME'"$x"
c 'a'"`echo q`"
y=''"$x"; c "$y"
### expect
2:[p][q]
1:[ap]
1:[$HOME1  2]
1:[aq]
1:[1  2]
### end

### quote_empty_quoted_beside_empty_at
# with no positional parameters, an empty quoted string next to "$@" still
# makes one empty field
c() { echo "$#:$(printf '[%s]' "$@")"; }
set --
c ""$@
c "$@"""
c ''"$@"
c "${@}"''
c "$@"
a=()
c "${a[@]}"""
c "${a[@]}"
e=
c "$e"""
### expect
1:[]
1:[]
1:[]
1:[]
0:[]
1:[]
0:[]
1:[]
### end

### quoted_comma_next_to_glob_in_assignment
v='a,b'*; echo "$v"
v={'a,b'}; echo "$v"
### expect
a,b*
{a,b}
### end

### quoted_text_next_to_glob_in_declaration
q='Q*'
declare v='a,b'*; echo "$v"
export v={'a,b'}; echo "$v"
readonly r='{a,b}'*; echo "$r"
f() { local v="$q,"?; echo "$v"; }; f
export v='x,'{b,c}; echo "$v"
declare v='a\,b'*; echo "$v"
### expect
a,b*
{a,b}
{a,b}*
Q*,?
x,c
a\,b*
### end

### declaration_operand_never_splits
e='s  t'
set -- a 'b c'
export v=$e"x"; echo "$v"
declare v="x,"*$e; echo "$v"
export v="$@"; echo "$v"
f() { local v=${u:-a b}'\'; echo "$v"; }; f
### expect
s  tx
x,*s  t
a b c
a b\
### end

### quoted_text_next_to_glob_in_keyed_element
shopt -s extglob
a=([1]={'a,b'} [2]=$'a,b'* [3]=a\,b* [4]=@(a','b) [5]=x@(a|b)d); declare -p a
declare -A m=([k]={'a,b'} ['x,'*]=v); echo "${m[k]} ${m['x,*']}"
### expect
declare -a a=([1]="{a,b}" [2]="a,b*" [3]="a,b*" [4]="@(a,b)" [5]="x@(a|b)d")
{a,b} v
### end

### quoted_glob_and_split_in_array_element
mkdir -p /tmp/qga && cd /tmp/qga && : > '*x' && : > ax
e='s  t'
a=('*'x*); declare -p a
a=('a\,b'* "x,"?$e $e"y"); declare -p a
### expect
declare -a a=([0]="*x")
declare -a a=([0]="a\\,b*" [1]="x,?s" [2]="t" [3]="s" [4]="ty")
### end

### quoted_text_in_word_starting_with_bracket
shopt -s extglob
printf '<%s>' [a]{'c,d',e} [a@('a|'b) ]$'x,'* [1]='$x'? }'a,b'*; echo
q=z; printf '<%s>' "$q"@('a|'b) [k]=@('a|'b)$q; echo
### expect
<[a]c,d><[a]e><[a@(a|b)><]x,*><[1]=$x?><}a,b*>
<z@(a|b)><[k]=@(a|b)z>
### end
