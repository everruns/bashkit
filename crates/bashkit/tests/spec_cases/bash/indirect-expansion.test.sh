### indirect_expansion_with_default_operator
# ${!var:-} should resolve indirect then apply default
name="TARGET"; export TARGET="value"
echo "${!name:-fallback}"
### expect
value
### end

### indirect_expansion_with_default_unset
# ${!var:-default} when target is unset should return default
name="MISSING_VAR"
echo "${!name:-fallback}"
### expect
fallback
### end

### indirect_expansion_with_default_empty
# ${!var:-default} when target is empty should return default
name="EMPTY_VAR"; export EMPTY_VAR=""
echo "${!name:-fallback}"
### expect
fallback
### end

### indirect_expansion_with_assign_operator
# ${!var:=default} should also work with indirect
name="UNSET_TARGET"
echo "${!name:=assigned}"
### expect
assigned
### end

### indirect_target_with_computed_subscript
# The subscript in the value is expanded like one in the script
a=(zero one two); b=(5); i=0
for t in 'a[$((i + 1))]' 'a[${#b[@]} + 1]' 'a[${b[0]} == 5]' 'a[${u:-2}]'; do echo "${!t}"; done
declare -A m=([k=v]=map)
t='m[${u:-k=v}]'; echo "${!t}"
### expect
one
two
one
two
map
### end

### indirect_target_subscript_is_read_in_its_turn
# An earlier part of the word changes what the subscript reads
a=(zero one two); declare -A c=([1-x]=old [2-x]=new); j=x
i=1; t='c[$i-$j]'; echo "$((i++))${!t}"
i=0; t='a[${i:-0}]'; echo "$((i++))${!t}"
i=0; t='a[$i + 1]'; echo "$((i++))${!t}"
### expect
1new
0one
0two
### end
