### assoc_declare_and_access
declare -A mymap
mymap[name]="Alice"
mymap[age]="30"
echo "${mymap[name]}"
echo "${mymap[age]}"
### expect
Alice
30
### end

### assoc_length
declare -A m
m[a]="1"
m[b]="2"
m[c]="3"
echo "${#m[@]}"
### expect
3
### end

### assoc_keys
declare -A m
m[x]="10"
m[y]="20"
for k in "${!m[@]}"; do echo "$k"; done | sort
### expect
x
y
### end

### assoc_all_values
declare -A m
m[a]="alpha"
m[b]="beta"
for v in "${m[@]}"; do echo "$v"; done | sort
### expect
alpha
beta
### end

### assoc_overwrite
declare -A m
m[key]="old"
m[key]="new"
echo "${m[key]}"
### expect
new
### end

### assoc_empty
declare -A m
echo ">${#m[@]}<"
### expect
>0<
### end

### assoc_unset_key
declare -A m
m[a]="1"
m[b]="2"
unset 'm[a]'
echo "${#m[@]}"
echo "${m[b]}"
### expect
1
2
### end

### assoc_declare_inline
declare -A m=([foo]="bar" [baz]="qux")
echo "${m[foo]}"
echo "${m[baz]}"
### expect
bar
qux
### end

### assoc_declare_inline_unquoted
declare -A m=([a]=1 [b]=2 [c]=3)
echo "${m[a]}"
echo "${m[c]}"
### expect
1
3
### end

### assoc_declare_inline_single_entry
declare -A m=([only]="value")
echo "${m[only]}"
echo "${#m[@]}"
### expect
value
1
### end

### assoc_declare_inline_overwrite
declare -A m=([k]="old")
m[k]="new"
echo "${m[k]}"
### expect
new
### end

### assoc_numeric_string_key
declare -A m
m[1]="one"
m[2]="two"
echo "${m[1]}"
echo "${m[2]}"
### expect
one
two
### end

### assoc_variable_key
declare -A m
key="mykey"
m[$key]="value"
echo "${m[$key]}"
echo "${m[mykey]}"
### expect
value
value
### end

### assoc_special_chars_value
declare -A m
m[key]="hello world"
echo "${m[key]}"
### expect
hello world
### end

### assoc_literal_key_not_variable
# Issue #861: subscripts should be literal strings, not variable lookups
x="outside"
declare -A map=([x]=found [outside]=wrong)
echo "${map[x]}"
### expect
found
### end

### assoc_literal_key_numeric_variable
i=999
declare -A assoc=([i]=correct [999]=incorrect)
echo "${assoc[i]}"
### expect
correct
### end

### assoc_assignment_literal_key
x="other"
declare -A m6
m6[x]="at-x"
m6[other]="at-other"
echo "${m6[x]} ${m6[other]}"
### expect
at-x at-other
### end

### assoc_loop_key_variable_does_not_interfere
a="wrong_a"
b="wrong_b"
c="wrong_c"
declare -A data=([a]=1 [b]=2 [c]=3)
for k in "${!data[@]}"; do
  echo "${k}=${data[$k]}"
done | sort
### expect
a=1
b=2
c=3
### end

### assoc_local_declare_then_assign
myfunc() {
  local -A m
  m["a"]="1"
  m["b"]="2"
  echo "count: ${#m[@]}"
  for k in "${!m[@]}"; do echo "key=$k"; done | sort
}
myfunc
### expect
count: 2
key=a
key=b
### end

### assoc_local_keys_in_cmdsub
myfunc() {
  local -A m
  m["a"]="1"
  m["b"]="2"
  result="$(printf '%s\n' "${!m[@]}" | sort)"
  echo "result: [$result]"
}
myfunc
### expect
result: [a
b]
### end

### assoc_key_command_substitution
declare -A m=()
m["$(echo hello)"]="world"
echo "count: ${#m[@]}"
for k in "${!m[@]}"; do echo "key=[$k] val=[${m[$k]}]"; done
### expect
count: 1
key=[hello] val=[world]
### end

### assoc_key_embedded_parameter_expansions
declare -A m=()
foo="left"
bar="right"
m["$foo$bar"]="combined"
m["prefix-$foo-$bar"]="mixed"
echo "${m[leftright]}"
echo "${m[prefix-left-right]}"
### expect
combined
mixed
### end

### assoc_iteration
declare -A m
m[a]="1"
m[b]="2"
m[c]="3"
for key in "${!m[@]}"; do
  echo "$key=${m[$key]}"
done | sort
### expect
a=1
b=2
c=3
### end

### assoc_read_key_arithmetic
declare -A c=([3]=five)
echo ${c[$((13%10))]} "${c[$((13%10))]}"
### expect
five five
### end

### assoc_read_key_case_operator
declare -A c=([a]=low)
w=A
echo ${c[${w,,}]} ${c["${w,,}"]} "${c["${w,,}"]}"
### expect
low low low
### end

### assoc_read_key_command_substitution
declare -A c=([a]=low ["x y"]=blank)
echo ${c[$(echo a)]} "${c[$(echo a)]}" "${c[$(echo "x y")]}" ${c[`echo a`]}
### expect
low low blank low
### end

### assoc_read_key_mixed_text
declare -A c=([a.b]=1 [a-1]=2 [ab]=3)
x=a
echo ${c[$x.b]} ${c[${x}-1]} ${c[a$(echo b)]} ${c[$x$(echo b)]}
### expect
1 2 3 3
### end

### assoc_read_key_with_operators
declare -A c=([a]=low)
w=A
echo ${c[${w,,}]:-none} ${c[${w}]:-none} ${c[${w,,}]+set} ${#c[${w,,}]}
echo ${c[${w,,}]:1} ${c[${w,,}]^^} ${c[${w,,}]#l} ${c[${w,,}]/o/0} ${c[${w,,}]@Q}
[[ ${c[${w,,}]} == low ]] && echo match
### expect
low none set 3
ow LOW ow l0w 'low'
match
### end

### assoc_read_key_assign_default
declare -A c
w=A
: ${c[${w,,}]:=new}
echo "${!c[@]}=${c[a]}"
### expect
a=new
### end

### assoc_read_key_quoted_default
declare -A c=([a]="x y")
printf '<%s>' ${c[$(echo a)]:-"p q"} z${c[$(echo a)]:-"p q"} ${c[$(echo b)]:-"p q"}
echo
### expect
<x><y><zx><y><p q>
### end

### assoc_read_key_expands_once
declare -A c=([1]=x [2]=y)
i=0
echo ${c[$((++i))]} "${c[$((++i))]:-none}" $i
### expect
x y 2
### end

### assoc_read_key_special_characters
declare -A c=(["a]b"]=1 ["a'b"]=2 ['a"b']=3 ['$x']=4 ['a\b']=5 ["*"]=6 ["@"]=7)
for k in "a]b" "a'b" 'a"b' '$x' 'a\b' "*" "@"; do
  echo "${c[$(printf %s "$k")]} ${#c[${k,,}]} ${c[${k,,}]:-none}"
done
### expect
1 1 1
2 1 2
3 1 3
4 1 4
5 1 5
6 1 6
7 1 7
### end

### assoc_read_key_nested_element
declare -A c=([a]=b [b]=c [c]=d)
echo ${c[${c[${c[a]}]}]} ${c[${c[$(echo a)]}]}
### expect
d c
### end

### assoc_read_key_nameref
declare -A c=([b]=x)
f() { local -n r=c; echo ${r[${1,,}]}; }
f B
### expect
x
### end

### assoc_read_key_single_quoted_is_literal
declare -A c=([a]=wrong ['$(echo a)']=literal)
echo ${c['$(echo a)']} "${c['$(echo a)']:-none}"
### expect
literal literal
### end

### assoc_read_key_value_is_not_expanded_again
declare -A c=([a]=wrong)
k='$(echo a)'
echo ${c[${k,,}]:-none} ${c["$k$k"]:-none} ${c[$k]:-none}
### expect
none none none
### end

### assoc_read_key_nounset_names_source_text
set -u
declare -A c=([a]=1)
w=ZZ
(echo ${c[${w,,}]}) 2>&1 | grep -o 'c\[.*'
(echo ${c[$(echo zz)]:?gone}) 2>&1 | grep -o 'c\[.*'
### expect
c[${w,,}]: unbound variable
c[$(echo zz)]: gone
### end

### assoc_read_key_indirect_data_never_runs
### bash_diff: values are data, never re-parsed as code (L-ARITH-001)
declare -A c=([a]=ran)
x='$(echo a)'
r='c[${x@P}]'
echo "${!r}"
### exit_code: 1
### expect
### end
