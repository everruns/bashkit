### extglob_at_basic
# @(a|b) matches exactly one alternative
shopt -s extglob
case "foo" in @(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_at_no_match
# @(a|b) doesn't match non-alternatives
shopt -s extglob
case "baz" in @(foo|bar)) echo "match";; *) echo "no";; esac
### expect
no
### end

### extglob_question_zero
# ?(a|b) matches zero occurrences
shopt -s extglob
case "" in ?(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_question_one
# ?(a|b) matches one occurrence
shopt -s extglob
case "foo" in ?(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_question_no_two
# ?(a|b) does NOT match two occurrences
shopt -s extglob
case "foobar" in ?(foo|bar)) echo "match";; *) echo "no";; esac
### expect
no
### end

### extglob_plus_one
# +(a|b) matches one occurrence
shopt -s extglob
case "foo" in +(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_plus_multiple
# +(a|b) matches multiple occurrences
shopt -s extglob
case "foobar" in +(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_plus_no_zero
# +(a|b) does NOT match zero
shopt -s extglob
case "" in +(foo|bar)) echo "match";; *) echo "no";; esac
### expect
no
### end

### extglob_star_zero
# *(a|b) matches zero occurrences
shopt -s extglob
case "" in *(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_star_multiple
# *(a|b) matches multiple occurrences
shopt -s extglob
case "foobarfoo" in *(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_not_basic
# !(a|b) matches anything except alternatives
shopt -s extglob
case "baz" in !(foo|bar)) echo "match";; *) echo "no";; esac
### expect
match
### end

### extglob_not_reject
# !(a|b) rejects exact matches
shopt -s extglob
case "foo" in !(foo|bar)) echo "match";; *) echo "no";; esac
### expect
no
### end

### extglob_conditional
# extglob in [[ == ]]
shopt -s extglob
[[ "hello" == @(hello|world) ]] && echo "yes" || echo "no"
### expect
yes
### end

### extglob_conditional_no
# extglob in [[ != ]]
shopt -s extglob
[[ "xyz" == @(hello|world) ]] && echo "yes" || echo "no"
### expect
no
### end

### extglob_off_literal
# Without extglob, @(...) is literal
case "@(foo)" in '@(foo)') echo "literal";; *) echo "no";; esac
### expect
literal
### end

### extglob_plus_utf8_no_panic
# Regression: non-ASCII value must not panic while backtracking +(...)
shopt -s extglob
v="é"
[[ "$v" == +(a) ]] && echo "yes" || echo "no"
### expect
no
### end

### extglob_pathname_negation
# !(pat) as a filename glob (no other glob chars in the word)
shopt -s extglob
mkdir -p /tmp/xg && cd /tmp/xg && touch a.c b.c a.h n.txt
echo !(*.c)
echo @(a|n).*
echo +(a).c
echo *.@(c|h)
### expect
a.h n.txt
a.c a.h n.txt
a.c
a.c a.h b.c
### end

### extglob_group_matches_empty_end
shopt -s extglob
for p in 'a!(b)' 'a!(b)c' 'a@(|b)' 'a+(|b)' 'a!(*)' 'a!(|b)' '*!(a)' 'a@(b)' 'a!(b)!(c)'; do
  for v in a ab ac abc; do [[ $v == $p ]] && printf '%s ' "$v"; done; echo "| $p"
done
x=ab; echo "${x%b!(c)}" "${x#a!(b)}" "${x/b!(z)/_}"
mkdir -p /tmp/qgb && cd /tmp/qgb && : > a && : > ab && echo a!(b) a!('b')
### expect
a ac abc | a!(b)
ac | a!(b)c
a ab | a@(|b)
a ab | a+(|b)
| a!(*)
ac abc | a!(|b)
ab ac abc | *!(a)
ab | a@(b)
a ab ac abc | a!(b)!(c)
a b a_
a a
### end

### extglob_repeat_with_empty_alternative_ends
shopt -s extglob
for v in '' a b aa ab aab; do
  for p in '+(a|)b' '*(a|)b' 'a+(a|)b' '+(|a)'; do [[ $v == $p ]] && printf '%s ' "$p"; done; echo "| $v"
done
### expect
+(|a) | 
+(|a) | a
+(a|)b *(a|)b | b
+(|a) | aa
+(a|)b *(a|)b a+(a|)b | ab
+(a|)b *(a|)b a+(a|)b | aab
### end
