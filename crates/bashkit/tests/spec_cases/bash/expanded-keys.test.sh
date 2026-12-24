### unset_quoted_key_with_special_characters
declare -A c=(['x y']=1 ['"q']=2 ['$z']=3 ["it's"]=4 ['$(x)']=5 ['a]b']=6 [k]=7)
for k in 'x y' '"q' '$z' "it's" '$(x)' 'a]b'; do unset 'c[$k]'; done
echo "${!c[@]}"
### expect
k
### end

### unset_expanded_key
declare -A c=(['x y']=1 ['a.b']=2 ['é']=3 [k]=4)
for k in 'x y' 'a.b' 'é'; do unset "c[$k]"; done
echo "${!c[@]}"
### expect
k
### end

### unset_requoted_key
declare -A c=(['x y']=1 ['$(x)']=2 ['`x`']=3 [k]=4)
for k in 'x y' '$(x)' '`x`'; do unset "c['$k']"; done
echo "${!c[@]}"
### expect
k
### end

### declare_key_from_a_variable
declare -A c
k='$(x) "y'
declare 'c[$k]=1' "c[a b]=2"
echo "${c[$k]} ${c['a b']} ${#c[@]}"
### expect
1 2 2
### end

### declare_list_from_a_string
declare -A src=([a]='$(x)' [b]='two words')
text=$(declare -p src)
declare -A "copy=${text#*=}"
declare -a "list=('\$(x)' b)"
echo "${copy[a]}|${copy[b]}|${list[0]}|${#list[@]}"
### expect
$(x)|two words|$(x)|2
### end
