# Expansion errors, `set -e` and handlers where no plain command holds the word
# (#3268). The matrices `expansion-errors`, `redirect-errexit` and `err-trap`
# cross the places; the cases here are the shapes that they leave out.

### unset_name_in_compound_words_stays_in_its_subshell
set -u
(case $nope in *) echo c;; esac; echo more) 2>/dev/null; echo "case $?"
(for i in $nope; do echo l; done; echo more) 2>/dev/null; echo "for $?"
(select i in $nope; do echo l; done; echo more) 2>/dev/null; echo "select $?"
( (case a in $nope) echo c;; esac; echo in); echo "mid $?") 2>/dev/null; echo "nested $?"
### expect
case 1
for 1
select 1
mid 1
nested 0
### end

### unset_name_inside_arithmetic
set -u
(: $(( $nope )); echo more) 2>&1 | sed 's/.*: line [0-9]*: //'
(for ((i = 0; i < 2; i += $nope)); do echo "l$i"; done; echo more) 2>/dev/null; echo "step $?"
(a=(1); echo "${a[$nope]}"; echo more) 2>/dev/null; echo "key $?"
(a[$nope]=1; echo more) 2>/dev/null; echo "store $?"
(v=abc; echo "${v:$nope:1}"; echo more) 2>/dev/null; echo "slice $?"
(echo $(( $1 )); echo more) 2>/dev/null; echo "positional $?"
echo $(( ${nope:-3} + 1 ))
### expect
nope: unbound variable
l0
step 1
key 1
store 1
slice 1
positional 1
4
### end

### substitution_after_an_error_in_the_word_does_not_run
set -u
(echo "$nope$(echo ran >&2)") 2>&1 | grep -c ran
### expect
0
### end

### redirect_word_error_of_a_program_or_subshell_fails_only_that
### bash_diff: bash -c gives 127 for this error; a script file gives 1
set -u
cat < $nope 2>/dev/null; echo "program $?"
(echo x) > $nope 2>/dev/null; echo "subshell $?"
({ echo x; } > $nope; echo more) 2>/dev/null; echo "group $?"
(read v <<< $nope; echo more) 2>/dev/null; echo "builtin $?"
### expect
program 1
subshell 1
group 1
builtin 1
### end

### for_clause_error_ends_the_loop_only
set -e
for ((i = 1/0; i < 1; i++)); do echo l; done 2>/dev/null
echo "status $?"
for ((i = 0; i < 1; i += 1/0)); do echo "l$i"; done 2>/dev/null
echo end
### expect
status 1
l0
end
### end

### subshell_level_after_a_failed_input_substitution
(x=$(< $((1/0)))) 2>/dev/null
echo "$BASH_SUBSHELL $(echo $BASH_SUBSHELL)"
### expect
0 1
### end

### posix_mode_turns_on_inherit_errexit
set -o posix
shopt inherit_errexit
(set -e; x=$(false; echo a); echo "no [$x]"); echo "status $?"
### expect
inherit_errexit	on
status 1
### end

### err_handler_failure_ends_the_shell_under_errexit
(trap 'echo e; (exit 7); echo no' ERR; set -e; (exit 4); echo end); echo $?
(trap 'echo e; false; echo yes' ERR; (exit 4); echo "end $?"); echo $?
### expect
e
7
e
yes
end 4
0
### end

### err_handler_runs_once_when_errexit_ends_nested_code
(trap 'echo e$?' ERR; set -e; eval 'eval "(exit 3)"'; echo end); echo $?
(trap 'echo e$?' ERR; set -e; f() { false; echo in; }; f; echo end); echo $?
(set -E; trap 'echo e$?' ERR; set -e; f() { (exit 4); }; g() { f; echo in; }; g; echo end); echo $?
(trap 'echo e$?' ERR; set -e; f() { return 3; }; f; echo end); echo $?
### expect
e3
3
1
e4
4
e3
3
### end

### signal_handler_failure_ends_the_shell_under_errexit
bash -c 'trap "false; echo no" USR1; set -e; kill -USR1 $$; echo end'; echo $?
### expect
1
### end

### array_literal_at_the_end_of_a_subshell
(a=(1 2)) && echo one
(declare a=(1)) && echo two
( (a=(1 2)) ) && echo three
echo "$(a=(1 2); (a=(3)); echo "${a[1]}")"
### expect
one
two
three
2
### end

### nested_groups_in_a_conditional
[[ ((a == b) || (a == a)) ]] && echo one
[[ (a && (b)) ]] && echo two
[[ ! ((a == a)) ]] || echo three
### expect
one
two
three
### end

### case_word_with_parentheses_in_a_substitution
echo "$(case $(echo 1) in 1) echo a;; esac)"
echo "$(case $((1 + (2))) in 3) echo b;; esac)"
echo "$(case ${y:-$((1))} in 1) echo c;; esac)"
echo "$(case $(case $((1)) in 1) echo 5;; esac) in 5) echo d;; esac)"
echo "$(case a in b|$(echo a)) echo e;; esac)"
echo "$(case <(echo a b) in *) echo f;; esac)"
echo "$(f() { case $1 in $(echo a)) echo g;; esac; }; f a)"
echo "$(function f { case $1 in a) echo h;; esac; }; f a)"
echo "$(for ((i=0;i<1;i++)) { case $i in 0) echo i;; esac; })"
echo "$(echo case time { function case; echo k)"
echo "$(echo $(echo a)#b c)"
### expect
a
b
c
d
e
f
g
h
i
case time { function case
k
a#b c
### end

### lineno_after_a_failed_expansion_with_a_here_document
# Bash 5.2 goes on counting from there; 5.3 prints 5
echo $((1/0)) 2>/dev/null <<E
1
2
E
echo $LINENO
### expect
2
### end
