# Quoted text and expansions inside an extglob group read as in any other word.
# Recorded from bash.

### extglob_group_text_plain
shopt -s extglob; set -f
x='*'; unset n; set -- '*' b
printf "<%s>" @($(echo '(')); echo
printf "<%s>" @($(echo "x'y")); echo
printf "<%s>" @($(printf '%s' 'a;b')); echo
printf "<%s>" @(`echo '$H'`); echo
printf "<%s>" @("$x"); echo
printf "<%s>" @("${x}"); echo
printf "<%s>" @("$(echo "$x")"); echo
printf "<%s>" @("`echo "$x"`"); echo
printf "<%s>" @($x); echo
printf "<%s>" @($x'b'); echo
printf "<%s>" @("$x"b); echo
printf "<%s>" @($'a\tb'); echo
printf "<%s>" @($"a b"); echo
printf "<%s>" @("${n:-'q'}"); echo
printf "<%s>" @(${n:-'q'}); echo
printf "<%s>" @($[1+2]); echo
printf "<%s>" @("$[1+2]"); echo
printf "<%s>" @($(echo '\')); echo
printf "<%s>" @("$(echo ')')"|'*'); echo
printf "<%s>" @("$*"); echo
printf "<%s>" @(\$x|\)|\`); echo
printf "<%s>" @(a|$(echo @(b|$(echo 'c d')))); echo
printf "<%s>" @("a\"b"|"$"|'c'); echo
### expect
<@(()>
<@(x'y)>
<@(a;b)>
<@($H)>
<@(*)>
<@(*)>
<@(*)>
<@(*)>
<@(*)>
<@(*b)>
<@(*b)>
<@(a	b)>
<@(a b)>
<@('q')>
<@(q)>
<@(3)>
<@(3)>
<@(\)>
<@()|*)>
<@(* b)>
<@($x|)|`)>
<@(a|@(b|c><d))>
<@(a"b|$|c)>
### end

### extglob_group_match_plain
shopt -s extglob
x='*'; unset n; set -- '*' b
for v in ab a 'a*' '*' 'a(' '(' 'a;b' 'aa;b' '\' 'a\' '$x' 'a$x' 'c d' 'ac d' '3' 'a3'; do
  printf '%s:' "$v"
  case $v in @($(echo '('))) printf " 0";; esac
  case $v in @($(echo "x'y"))) printf " 1";; esac
  case $v in @($(printf '%s' 'a;b'))) printf " 2";; esac
  case $v in @(`echo '$H'`)) printf " 3";; esac
  case $v in @("$x")) printf " 4";; esac
  case $v in @("${x}")) printf " 5";; esac
  case $v in @("$(echo "$x")")) printf " 6";; esac
  case $v in @("`echo "$x"`")) printf " 7";; esac
  case $v in @($x)) printf " 8";; esac
  case $v in @($x'b')) printf " 9";; esac
  case $v in @("$x"b)) printf " 10";; esac
  case $v in @($'a\tb')) printf " 11";; esac
  case $v in @($"a b")) printf " 12";; esac
  case $v in @("${n:-'q'}")) printf " 13";; esac
  case $v in @(${n:-'q'})) printf " 14";; esac
  case $v in @($[1+2])) printf " 15";; esac
  case $v in @("$[1+2]")) printf " 16";; esac
  case $v in @($(echo '\'))) printf " 17";; esac
  case $v in @("$(echo ')')"|'*')) printf " 18";; esac
  case $v in @("$*")) printf " 19";; esac
  case $v in @(\$x|\)|\`)) printf " 20";; esac
  case $v in @(a|$(echo @(b|$(echo 'c d'))))) printf " 21";; esac
  case $v in @("a\"b"|"$"|'c')) printf " 22";; esac
  echo
done
### expect
ab: 8 9
a: 8 21
a*: 8
*: 4 5 6 7 8 18
a(: 8
(: 8
a;b: 2 8 9
aa;b: 8 9
\: 8
a\: 8
$x: 8 20
a$x: 8
c d: 8 21
ac d: 8
3: 8 15 16
a3: 8
### end

### extglob_group_text_after_double_quotes
shopt -s extglob; set -f
x='*'; unset n; set -- '*' b
printf "<%s>" "a"@($(echo '(')); echo
printf "<%s>" "a"@($(echo "x'y")); echo
printf "<%s>" "a"@($(printf '%s' 'a;b')); echo
printf "<%s>" "a"@(`echo '$H'`); echo
printf "<%s>" "a"@("$x"); echo
printf "<%s>" "a"@("${x}"); echo
printf "<%s>" "a"@("$(echo "$x")"); echo
printf "<%s>" "a"@("`echo "$x"`"); echo
printf "<%s>" "a"@($x); echo
printf "<%s>" "a"@($x'b'); echo
printf "<%s>" "a"@("$x"b); echo
printf "<%s>" "a"@($'a\tb'); echo
printf "<%s>" "a"@($"a b"); echo
printf "<%s>" "a"@("${n:-'q'}"); echo
printf "<%s>" "a"@(${n:-'q'}); echo
printf "<%s>" "a"@($[1+2]); echo
printf "<%s>" "a"@("$[1+2]"); echo
printf "<%s>" "a"@("$(echo ')')"|'*'); echo
printf "<%s>" "a"@("$*"); echo
printf "<%s>" "a"@(\$x|\)|\`); echo
printf "<%s>" "a"@(a|$(echo @(b|$(echo 'c d')))); echo
printf "<%s>" "a"@("a\"b"|"$"|'c'); echo
### expect
<a@(()>
<a@(x'y)>
<a@(a;b)>
<a@($H)>
<a@(*)>
<a@(*)>
<a@(*)>
<a@(*)>
<a@(*)>
<a@(*b)>
<a@(*b)>
<a@(a	b)>
<a@(a b)>
<a@('q')>
<a@(q)>
<a@(3)>
<a@(3)>
<a@()|*)>
<a@(* b)>
<a@($x|)|`)>
<a@(a|@(b|c><d))>
<a@(a"b|$|c)>
### end

### extglob_group_match_after_double_quotes
shopt -s extglob
x='*'; unset n; set -- '*' b
for v in ab a 'a*' '*' 'a(' '(' 'a;b' 'aa;b' '\' 'a\' '$x' 'a$x' 'c d' 'ac d' '3' 'a3'; do
  printf '%s:' "$v"
  case $v in "a"@($(echo '('))) printf " 0";; esac
  case $v in "a"@($(echo "x'y"))) printf " 1";; esac
  case $v in "a"@($(printf '%s' 'a;b'))) printf " 2";; esac
  case $v in "a"@(`echo '$H'`)) printf " 3";; esac
  case $v in "a"@("$x")) printf " 4";; esac
  case $v in "a"@("${x}")) printf " 5";; esac
  case $v in "a"@("$(echo "$x")")) printf " 6";; esac
  case $v in "a"@("`echo "$x"`")) printf " 7";; esac
  case $v in "a"@($x)) printf " 8";; esac
  case $v in "a"@($x'b')) printf " 9";; esac
  case $v in "a"@("$x"b)) printf " 10";; esac
  case $v in "a"@($'a\tb')) printf " 11";; esac
  case $v in "a"@($"a b")) printf " 12";; esac
  case $v in "a"@("${n:-'q'}")) printf " 13";; esac
  case $v in "a"@(${n:-'q'})) printf " 14";; esac
  case $v in "a"@($[1+2])) printf " 15";; esac
  case $v in "a"@("$[1+2]")) printf " 16";; esac
  case $v in "a"@($(echo '\'))) printf " 17";; esac
  case $v in "a"@("$(echo ')')"|'*')) printf " 18";; esac
  case $v in "a"@("$*")) printf " 19";; esac
  case $v in "a"@(\$x|\)|\`)) printf " 20";; esac
  case $v in "a"@(a|$(echo @(b|$(echo 'c d'))))) printf " 21";; esac
  case $v in "a"@("a\"b"|"$"|'c')) printf " 22";; esac
  echo
done
### expect
ab: 8 9 21
a: 8
a*: 4 5 6 7 8 18
*:
a(: 8
(:
a;b: 8 9
aa;b: 2 8 9
\:
a\: 8
$x:
a$x: 8 20
c d:
ac d: 8 21
3:
a3: 8 15 16
### end

### extglob_group_text_after_single_quotes
shopt -s extglob; set -f
x='*'; unset n; set -- '*' b
printf "<%s>" 'a'@($(echo '(')); echo
printf "<%s>" 'a'@($(echo "x'y")); echo
printf "<%s>" 'a'@($(printf '%s' 'a;b')); echo
printf "<%s>" 'a'@(`echo '$H'`); echo
printf "<%s>" 'a'@("$x"); echo
printf "<%s>" 'a'@("${x}"); echo
printf "<%s>" 'a'@("$(echo "$x")"); echo
printf "<%s>" 'a'@("`echo "$x"`"); echo
printf "<%s>" 'a'@($x); echo
printf "<%s>" 'a'@($x'b'); echo
printf "<%s>" 'a'@("$x"b); echo
printf "<%s>" 'a'@($'a\tb'); echo
printf "<%s>" 'a'@($"a b"); echo
printf "<%s>" 'a'@("${n:-'q'}"); echo
printf "<%s>" 'a'@(${n:-'q'}); echo
printf "<%s>" 'a'@($[1+2]); echo
printf "<%s>" 'a'@("$[1+2]"); echo
printf "<%s>" 'a'@("$(echo ')')"|'*'); echo
printf "<%s>" 'a'@("$*"); echo
printf "<%s>" 'a'@(\$x|\)|\`); echo
printf "<%s>" 'a'@(a|$(echo @(b|$(echo 'c d')))); echo
printf "<%s>" 'a'@("a\"b"|"$"|'c'); echo
### expect
<a@(()>
<a@(x'y)>
<a@(a;b)>
<a@($H)>
<a@(*)>
<a@(*)>
<a@(*)>
<a@(*)>
<a@(*)>
<a@(*b)>
<a@(*b)>
<a@(a	b)>
<a@(a b)>
<a@('q')>
<a@(q)>
<a@(3)>
<a@(3)>
<a@()|*)>
<a@(* b)>
<a@($x|)|`)>
<a@(a|@(b|c><d))>
<a@(a"b|$|c)>
### end

### extglob_group_match_after_single_quotes
shopt -s extglob
x='*'; unset n; set -- '*' b
for v in ab a 'a*' '*' 'a(' '(' 'a;b' 'aa;b' '\' 'a\' '$x' 'a$x' 'c d' 'ac d' '3' 'a3'; do
  printf '%s:' "$v"
  case $v in 'a'@($(echo '('))) printf " 0";; esac
  case $v in 'a'@($(echo "x'y"))) printf " 1";; esac
  case $v in 'a'@($(printf '%s' 'a;b'))) printf " 2";; esac
  case $v in 'a'@(`echo '$H'`)) printf " 3";; esac
  case $v in 'a'@("$x")) printf " 4";; esac
  case $v in 'a'@("${x}")) printf " 5";; esac
  case $v in 'a'@("$(echo "$x")")) printf " 6";; esac
  case $v in 'a'@("`echo "$x"`")) printf " 7";; esac
  case $v in 'a'@($x)) printf " 8";; esac
  case $v in 'a'@($x'b')) printf " 9";; esac
  case $v in 'a'@("$x"b)) printf " 10";; esac
  case $v in 'a'@($'a\tb')) printf " 11";; esac
  case $v in 'a'@($"a b")) printf " 12";; esac
  case $v in 'a'@("${n:-'q'}")) printf " 13";; esac
  case $v in 'a'@(${n:-'q'})) printf " 14";; esac
  case $v in 'a'@($[1+2])) printf " 15";; esac
  case $v in 'a'@("$[1+2]")) printf " 16";; esac
  case $v in 'a'@($(echo '\'))) printf " 17";; esac
  case $v in 'a'@("$(echo ')')"|'*')) printf " 18";; esac
  case $v in 'a'@("$*")) printf " 19";; esac
  case $v in 'a'@(\$x|\)|\`)) printf " 20";; esac
  case $v in 'a'@(a|$(echo @(b|$(echo 'c d'))))) printf " 21";; esac
  case $v in 'a'@("a\"b"|"$"|'c')) printf " 22";; esac
  echo
done
### expect
ab: 8 9 21
a: 8
a*: 4 5 6 7 8 18
*:
a(: 8
(:
a;b: 8 9
aa;b: 2 8 9
\:
a\: 8
$x:
a$x: 8 20
c d:
ac d: 8 21
3:
a3: 8 15 16
### end

### extglob_group_in_other_places
shopt -s extglob
x='*'; v='ab*'
echo "${v#@("$x")}" "${v/@("$x")/-}" "${v%@("$x")}"
[[ ab == @("$x") ]] && echo match || echo no
v="x'y(z"; echo "${v//@($(echo "'")|"$(echo '(')")/-}"
echo @(a\
b|"c\
d")
case '(*z' in "$(echo '(')"'*'*) echo y;; *) echo n;; esac
case '(az' in "$(echo '(')"'*'*) echo y;; *) echo n;; esac
### expect
ab* ab- ab
no
x-y-z
@(ab|cd)
y
n
### end
