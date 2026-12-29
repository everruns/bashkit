# Quotes, `${...}` and `\$` inside `$(...)`, `<(...)` and here-documents: each may hold
# a `)` or a quote that does not end the substitution. Recorded from bash.

### subst_quotes_plain
shopt -s extglob
echo $(echo $'it\'s'); echo end
echo $(echo $'a)b'); echo end
echo $(echo $'a\\'); echo end
echo $(echo $'\')\''); echo end
echo $(echo a$'\''b); echo end
echo $(echo "$'x'"); echo end
echo $(echo $"it's"); echo end
echo $(echo $$'x'|sed 's/[0-9]//g'); echo end
echo $(echo "$(echo $'\'')"); echo end
echo $(echo ${x:-$'\''}); echo end
echo $(echo ${x:-"it's"}); echo end
echo $(echo "${x:-"a)b"}"); echo end
echo $(echo ${x:-')'}); echo end
echo $(echo $'\'' # it's

); echo end
echo $(cat <<$'E'
it's )
E

); echo end
echo $(echo \$'a)b'); echo end
echo $(echo '$'\'); echo end
echo $(x=$'\''; echo "$x"); echo end
echo $(case $'\'' in $'\'') echo y;; esac); echo end
echo $(echo $((1+1))$'\''); echo end
echo $(echo `echo $'\''`); echo end
echo $(echo @($'\''|b)); echo end
echo $([[ $'\'' == $'\'' ]] && echo y); echo end
echo $(a=($'\'' ')'); echo ${#a[@]}
); echo end
### expect
it's
end
a)b
end
a\
end
')'
end
a'b
end
$'x'
end
it's
end
x
end
'
end
'
end
it's
end
a)b
end
)
end
'
end
it's )
end
$a)b
end
$'
end
'
end
y
end
2'
end
'
end
@('|b)
end
y
end
2
end
### end

### subst_quotes_quoted
shopt -s extglob
echo "$(echo $'it\'s')"; echo end
echo "$(echo $'a)b')"; echo end
echo "$(echo $'a\\')"; echo end
echo "$(echo $'\')\'')"; echo end
echo "$(echo a$'\''b)"; echo end
echo "$(echo "$'x'")"; echo end
echo "$(echo $"it's")"; echo end
echo "$(echo $$'x'|sed 's/[0-9]//g')"; echo end
echo "$(echo "$(echo $'\'')")"; echo end
echo "$(echo ${x:-"it's"})"; echo end
echo "$(echo "${x:-"a)b"}")"; echo end
echo "$(echo ${x:-')'})"; echo end
echo "$(echo $'\'' # it's

)"; echo end
echo "$(cat <<$'E'
it's )
E

)"; echo end
echo "$(echo \$'a)b')"; echo end
echo "$(echo '$'\')"; echo end
echo "$(x=$'\''; echo "$x")"; echo end
echo "$(case $'\'' in $'\'') echo y;; esac)"; echo end
echo "$(echo $((1+1))$'\'')"; echo end
echo "$(echo `echo $'\''`)"; echo end
echo "$([[ $'\'' == $'\'' ]] && echo y)"; echo end
echo "$(a=($'\'' ')'); echo ${#a[@]}
)"; echo end
### expect
it's
end
a)b
end
a\
end
')'
end
a'b
end
$'x'
end
it's
end
x
end
'
end
it's
end
a)b
end
)
end
'
end
it's )
end
$a)b
end
$'
end
'
end
y
end
2'
end
'
end
y
end
2
end
### end

### subst_quotes_assigned
shopt -s extglob
x=$(echo $'it\'s') y=2; echo "$x$y"
x=$(echo $'a)b') y=2; echo "$x$y"
x=$(echo $'a\\') y=2; echo "$x$y"
x=$(echo $'\')\'') y=2; echo "$x$y"
x=$(echo a$'\''b) y=2; echo "$x$y"
x=$(echo "$'x'") y=2; echo "$x$y"
x=$(echo $"it's") y=2; echo "$x$y"
x=$(echo $$'x'|sed 's/[0-9]//g') y=2; echo "$x$y"
x=$(echo "$(echo $'\'')") y=2; echo "$x$y"
x=$(echo ${x:-$'\''}) y=2; echo "$x$y"
x=$(echo ${x:-"it's"}) y=2; echo "$x$y"
x=$(echo "${x:-"a)b"}") y=2; echo "$x$y"
x=$(echo ${x:-')'}) y=2; echo "$x$y"
x=$(echo $'\'' # it's

) y=2; echo "$x$y"
x=$(cat <<$'E'
it's )
E

) y=2; echo "$x$y"
x=$(echo \$'a)b') y=2; echo "$x$y"
x=$(echo '$'\') y=2; echo "$x$y"
x=$(x=$'\''; echo "$x") y=2; echo "$x$y"
x=$(case $'\'' in $'\'') echo y;; esac) y=2; echo "$x$y"
x=$(echo $((1+1))$'\'') y=2; echo "$x$y"
x=$(echo `echo $'\''`) y=2; echo "$x$y"
x=$(echo @($'\''|b)) y=2; echo "$x$y"
x=$([[ $'\'' == $'\'' ]] && echo y) y=2; echo "$x$y"
x=$(a=($'\'' ')'); echo ${#a[@]}
) y=2; echo "$x$y"
### expect
it's2
a)b2
a\2
')'2
a'b2
$'x'2
it's2
x2
'2
'2
'2
'2
'2
'2
it's )2
$a)b2
$'2
'2
y2
2'2
'2
@('|b)2
y2
22
### end

### subst_quotes_process
shopt -s extglob
cat <(echo $'it\'s'); echo end
cat <(echo $'a)b'); echo end
cat <(echo $'a\\'); echo end
cat <(echo $'\')\''); echo end
cat <(echo a$'\''b); echo end
cat <(echo "$'x'"); echo end
cat <(echo $"it's"); echo end
cat <(echo $$'x'|sed 's/[0-9]//g'); echo end
cat <(echo "$(echo $'\'')"); echo end
cat <(echo ${x:-$'\''}); echo end
cat <(echo ${x:-"it's"}); echo end
cat <(echo "${x:-"a)b"}"); echo end
cat <(echo ${x:-')'}); echo end
cat <(echo $'\'' # it's

); echo end
cat <(cat <<$'E'
it's )
E

); echo end
cat <(echo \$'a)b'); echo end
cat <(echo '$'\'); echo end
cat <(x=$'\''; echo "$x"); echo end
cat <(case $'\'' in $'\'') echo y;; esac); echo end
cat <(echo $((1+1))$'\''); echo end
cat <(echo `echo $'\''`); echo end
cat <(echo @($'\''|b)); echo end
cat <([[ $'\'' == $'\'' ]] && echo y); echo end
cat <(a=($'\'' ')'); echo ${#a[@]}
); echo end
### expect
it's
end
a)b
end
a\
end
')'
end
a'b
end
$'x'
end
it's
end
x
end
'
end
'
end
it's
end
a)b
end
)
end
'
end
it's )
end
$a)b
end
$'
end
'
end
y
end
2'
end
'
end
@('|b)
end
y
end
2
end
### end

### subst_quotes_operand
shopt -s extglob
echo ${n:-$(echo $'it\'s')}; echo end
echo ${n:-$(echo $'a)b')}; echo end
echo ${n:-$(echo $'a\\')}; echo end
echo ${n:-$(echo $'\')\'')}; echo end
echo ${n:-$(echo a$'\''b)}; echo end
echo ${n:-$(echo "$'x'")}; echo end
echo ${n:-$(echo $"it's")}; echo end
echo ${n:-$(echo $$'x'|sed 's/[0-9]//g')}; echo end
echo ${n:-$(echo "$(echo $'\'')")}; echo end
echo ${n:-$(echo ${x:-$'\''})}; echo end
echo ${n:-$(echo ${x:-"it's"})}; echo end
echo ${n:-$(echo "${x:-"a)b"}")}; echo end
echo ${n:-$(echo ${x:-')'})}; echo end
echo ${n:-$(echo $'\'' # it's

)}; echo end
echo ${n:-$(cat <<$'E'
it's )
E

)}; echo end
echo ${n:-$(echo \$'a)b')}; echo end
echo ${n:-$(echo '$'\')}; echo end
echo ${n:-$(x=$'\''; echo "$x")}; echo end
echo ${n:-$(case $'\'' in $'\'') echo y;; esac)}; echo end
echo ${n:-$(echo $((1+1))$'\'')}; echo end
echo ${n:-$(echo `echo $'\''`)}; echo end
echo ${n:-$(echo @($'\''|b))}; echo end
echo ${n:-$([[ $'\'' == $'\'' ]] && echo y)}; echo end
echo ${n:-$(a=($'\'' ')'); echo ${#a[@]}
)}; echo end
### expect
it's
end
a)b
end
a\
end
')'
end
a'b
end
$'x'
end
it's
end
x
end
'
end
'
end
it's
end
a)b
end
)
end
'
end
it's )
end
$a)b
end
$'
end
'
end
y
end
2'
end
'
end
@('|b)
end
y
end
2
end
### end

### subst_quotes_nested
shopt -s extglob
echo "a$(echo $(echo $'it\'s'))b"; echo end
echo "a$(echo $(echo $'a)b'))b"; echo end
echo "a$(echo $(echo $'a\\'))b"; echo end
echo "a$(echo $(echo $'\')\''))b"; echo end
echo "a$(echo $(echo a$'\''b))b"; echo end
echo "a$(echo $(echo "$'x'"))b"; echo end
echo "a$(echo $(echo $"it's"))b"; echo end
echo "a$(echo $(echo $$'x'|sed 's/[0-9]//g'))b"; echo end
echo "a$(echo $(echo "$(echo $'\'')"))b"; echo end
echo "a$(echo $(echo ${x:-$'\''}))b"; echo end
echo "a$(echo $(echo ${x:-"it's"}))b"; echo end
echo "a$(echo $(echo "${x:-"a)b"}"))b"; echo end
echo "a$(echo $(echo ${x:-')'}))b"; echo end
echo "a$(echo $(echo $'\'' # it's

))b"; echo end
echo "a$(echo $(cat <<$'E'
it's )
E

))b"; echo end
echo "a$(echo $(echo \$'a)b'))b"; echo end
echo "a$(echo $(echo '$'\'))b"; echo end
echo "a$(echo $(x=$'\''; echo "$x"))b"; echo end
echo "a$(echo $(case $'\'' in $'\'') echo y;; esac))b"; echo end
echo "a$(echo $(echo $((1+1))$'\''))b"; echo end
echo "a$(echo $(echo `echo $'\''`))b"; echo end
echo "a$(echo $(echo @($'\''|b)))b"; echo end
echo "a$(echo $([[ $'\'' == $'\'' ]] && echo y))b"; echo end
### expect
ait'sb
end
aa)bb
end
aa\b
end
a')'b
end
aa'bb
end
a$'x'b
end
ait'sb
end
axb
end
a'b
end
a'b
end
ait'sb
end
aa)bb
end
a)b
end
a'b
end
ait's )b
end
a$a)bb
end
a$'b
end
a'b
end
ayb
end
a2'b
end
a'b
end
a@('|b)b
end
ayb
end
### end

### subst_quotes_heredoc
shopt -s extglob
cat <<E
$(echo $'it\'s')
E
echo end
cat <<E
$(echo $'a)b')
E
echo end
cat <<E
$(echo $'a\\')
E
echo end
cat <<E
$(echo $'\')\'')
E
echo end
cat <<E
$(echo a$'\''b)
E
echo end
cat <<E
$(echo "$'x'")
E
echo end
cat <<E
$(echo $"it's")
E
echo end
cat <<E
$(echo $$'x'|sed 's/[0-9]//g')
E
echo end
cat <<E
$(echo "$(echo $'\'')")
E
echo end
cat <<E
$(echo ${x:-$'\''})
E
echo end
cat <<E
$(echo ${x:-"it's"})
E
echo end
cat <<E
$(echo "${x:-"a)b"}")
E
echo end
cat <<E
$(echo ${x:-')'})
E
echo end
cat <<E
$(echo $'\'' # it's

)
E
echo end
cat <<E
$(echo \$'a)b')
E
echo end
cat <<E
$(echo '$'\')
E
echo end
cat <<E
$(x=$'\''; echo "$x")
E
echo end
cat <<E
$(case $'\'' in $'\'') echo y;; esac)
E
echo end
cat <<E
$(echo $((1+1))$'\'')
E
echo end
cat <<E
$(echo `echo $'\''`)
E
echo end
cat <<E
$(echo @($'\''|b))
E
echo end
cat <<E
$([[ $'\'' == $'\'' ]] && echo y)
E
echo end
cat <<E
$(a=($'\'' ')'); echo ${#a[@]}
)
E
echo end
### expect
it's
end
a)b
end
a\
end
')'
end
a'b
end
$'x'
end
it's
end
x
end
'
end
'
end
it's
end
a)b
end
)
end
'
end
$a)b
end
$'
end
'
end
y
end
2'
end
'
end
@('|b)
end
y
end
2
end
### end

### subst_braces_and_escaped_dollars
unset x
echo $(echo ${x:-a)b}); echo end
unset x
echo $(echo "\$(a"); echo end
unset x
echo $(echo ${x:-a b # c)}); echo end
unset x
echo $(echo ${#x} ${x#)}); echo end
unset x
echo $(echo ${x:-{a)}}); echo end
unset x
echo $(echo "\${)"); echo end
unset x
echo $(echo $\{a}); echo end
unset x
echo $\{a} $\x '$'\{b} a$\{c}$\d
unset x
echo 'q'$\{a} "q"$\x
unset x
x=1; echo $\x $x $\
x
unset x
shopt -s extglob
echo @($\{a}|$\x)
unset x
echo $(echo "${x:-\})}"); echo end
unset x
cat <<$'E'
a $x
E
echo end
unset x
cat <<$"E"
a $x
E
echo end
unset x
cat <<$'a b'
a $x
a b
echo end
unset x
cat <<a$'E'
q
aE
echo end
unset x
cat <<$E
q
$E
echo end
unset x
cat <<\$'E'
q
$E
echo end
unset x
echo $(echo ${x:-'}'} ')'); echo end
unset x
echo $(echo ${x:-$(echo ')')} ); echo end
unset x
x=$(echo "${a["1"]}" ")"); echo "$x"
unset x
echo $(x=abc; echo ${x/b/)} ${x%)*}); echo end
unset x
echo $(echo $'\x29\'' $$ | tr -d 0-9); echo end
unset x
echo `echo ${x:-a)b} $'\''`; echo end
unset x
echo <(echo ${x:-)}) | wc -l
unset x
echo $(case $x in ${y:-)}) echo q;; *) echo r;; esac)
unset x
echo $(echo $((${#x}+1)) ${x:-$((1+1))}); echo end
unset x
echo $(echo "$" "$"); echo end
unset x
echo $(echo a$ {b}); echo end
unset x
echo $(echo "a${x}"{1,2}")"); echo end
### expect
a)b
end
$(a
end
a b # c)
end
0
end
{a)}
end
${)
end
${a}
end
${a} $x ${b} a${c}$d
q${a} q$x
$x 1 1
@(${a}|$x)
})
end
a $x
end
a $x
end
a $x
end
q
end
q
end
q
end
} )
end
)
end
 )
a)c abc
end
)'
end
a)b '
end
1
r
1 2
end
$ $
end
a$ {b}
end
a1) a2)
end
### end
