# Lines before an unclosed quote or expansion run first, then the shell reports it (#3251)
# Expected output recorded from bash 5.2.21.

### at_the_end_of_a_script
for s in 'echo a\n"\n' 'echo a\necho $(\n' 'echo a\n`\n' 'echo a\necho ${x\n' 'echo a\nx=$((1+\n' 'echo a; echo b "c\necho d\n' 'if true; then\necho a\n"\n' 'echo a\nif true; then\n' 'echo a\nfoo) x\necho b\n' 'echo a\necho $(echo "x)\n' 'f() {\necho "\n}\n' 'echo a\necho "$(b"\n' 'echo a\ncase "\n' 'echo a\necho $(echo $(x)\n'; do printf "$s" > s; bash s 2> /dev/null; echo "[$?]"; done
### expect
a
[2]
a
[2]
a
[2]
a
[2]
a
[2]
[2]
[2]
a
[2]
a
[2]
a
[2]
[2]
a
[2]
a
[2]
a
[2]
### end

### in_eval_and_source
eval 'echo a
"' 2> /dev/null; echo "eval $?"; printf 'echo a\n"\n' > s; . ./s 2> /dev/null; echo "source $?"; bash < s 2> /dev/null; echo "stdin $?"
### expect
a
eval 2
a
source 2
a
stdin 2
### end
