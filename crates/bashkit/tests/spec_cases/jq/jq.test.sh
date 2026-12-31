### jq_identity
# Identity filter - pretty-printed output
echo '{"a":1}' | jq '.'
### expect
{
  "a": 1
}
### end

### jq_field
# Field access
echo '{"name":"test"}' | jq '.name'
### expect
"test"
### end

### jq_nested
# Nested field access
echo '{"a":{"b":{"c":1}}}' | jq '.a.b.c'
### expect
1
### end

### jq_array_index
# Array index
echo '[1,2,3]' | jq '.[1]'
### expect
2
### end

### jq_array_all
# All array elements
echo '[1,2,3]' | jq '.[]'
### expect
1
2
3
### end

### jq_keys
# Object keys - pretty-printed array output
echo '{"a":1,"b":2}' | jq 'keys'
### expect
[
  "a",
  "b"
]
### end

### jq_length
# Length of array
echo '[1,2,3,4,5]' | jq 'length'
### expect
5
### end

### jq_length_string
# Length of string
echo '"hello"' | jq 'length'
### expect
5
### end

### jq_select
# Select filter
echo '[1,2,3,4,5]' | jq '.[] | select(. > 3)'
### expect
4
5
### end

### jq_map
# Map operation - pretty-printed array output
echo '[1,2,3]' | jq 'map(. * 2)'
### expect
[
  2,
  4,
  6
]
### end

### jq_filter
# Filter with select and array construction - pretty-printed output
echo '[1,2,3,4,5]' | jq '[.[] | select(. > 2)]'
### expect
[
  3,
  4,
  5
]
### end

### jq_map_alternate
# Map with array construction syntax - pretty-printed output
echo '[1,2,3]' | jq '[.[] * 2]'
### expect
[
  2,
  4,
  6
]
### end

### jq_add
# Add array elements
echo '[1,2,3]' | jq 'add'
### expect
6
### end

### jq_raw_output
# Raw output mode outputs strings without quotes
echo '{"name":"test"}' | jq -r '.name'
### expect
test
### end

### jq_type
# Type check
echo '123' | jq 'type'
### expect
"number"
### end

### jq_null
# Null handling
echo '{"a":null}' | jq '.a'
### expect
null
### end

### jq_boolean
# Boolean values
echo 'true' | jq 'not'
### expect
false
### end

### jq_string_interpolation
# String interpolation
echo '{"name":"world"}' | jq '"hello \(.name)"'
### expect
"hello world"
### end

### jq_object_construction
# Object construction - pretty-printed output
echo '{"a":1,"b":2}' | jq '{x:.a,y:.b}'
### expect
{
  "x": 1,
  "y": 2
}
### end

### jq_array_construction
# Array construction - pretty-printed output
echo '{"a":1,"b":2}' | jq '[.a,.b]'
### expect
[
  1,
  2
]
### end

### jq_pipe
# Pipe operator
echo '{"items":[1,2,3]}' | jq '.items | add'
### expect
6
### end

### jq_first
# First element
echo '[1,2,3]' | jq 'first'
### expect
1
### end

### jq_last
# Last element
echo '[1,2,3]' | jq 'last'
### expect
3
### end

### jq_nested_object
# Nested object - pretty-printed with proper indentation
echo '{"a":{"b":{"c":1}}}' | jq '.'
### expect
{
  "a": {
    "b": {
      "c": 1
    }
  }
}
### end

### jq_compact_output
# Compact output mode outputs JSON without pretty-printing
echo '{"a": 1, "b": 2}' | jq -c '.'
### expect
{"a":1,"b":2}
### end

### jq_sort_keys
# Sort keys mode outputs objects with keys in sorted order
echo '{"z":1,"a":2}' | jq -S '.'
### expect
{
  "a": 2,
  "z": 1
}
### end

### jq_slurp
# Slurp mode reads all inputs into a single array
printf '1\n2\n3\n' | jq -s '.'
### expect
[
  1,
  2,
  3
]
### end

### jq_has
# Has function
echo '{"a":1}' | jq 'has("a")'
### expect
true
### end

### jq_has_missing
# Has function for missing key
echo '{"a":1}' | jq 'has("b")'
### expect
false
### end

### jq_values
# Values function
echo '{"a":1,"b":2}' | jq '[.[] | values]'
### expect
[
  1,
  2
]
### end

### jq_empty
# Empty filter
echo '{}' | jq 'empty'
### expect
### end

### jq_split
# String split
echo '"a,b,c"' | jq 'split(",")'
### expect
[
  "a",
  "b",
  "c"
]
### end

### jq_join
# Array join
echo '["a","b","c"]' | jq 'join(",")'
### expect
"a,b,c"
### end

### jq_min
# Min of array
echo '[3,1,2]' | jq 'min'
### expect
1
### end

### jq_max
# Max of array
echo '[3,1,2]' | jq 'max'
### expect
3
### end

### jq_sort
# Sort array
echo '[3,1,2]' | jq 'sort'
### expect
[
  1,
  2,
  3
]
### end

### jq_reverse
# Reverse array
echo '[1,2,3]' | jq 'reverse'
### expect
[
  3,
  2,
  1
]
### end

### jq_unique
# Unique elements
echo '[1,2,2,3,3,3]' | jq 'unique'
### expect
[
  1,
  2,
  3
]
### end

### jq_flatten
# Flatten nested arrays
echo '[[1,2],[3,[4,5]]]' | jq 'flatten'
### expect
[
  1,
  2,
  3,
  4,
  5
]
### end

### jq_group_by
# Group array elements by key
echo '[{"k":"a","v":1},{"k":"b","v":2},{"k":"a","v":3}]' | jq 'group_by(.k)'
### expect
[
  [
    {
      "k": "a",
      "v": 1
    },
    {
      "k": "a",
      "v": 3
    }
  ],
  [
    {
      "k": "b",
      "v": 2
    }
  ]
]
### end

### jq_contains
# Contains check
echo '[1,2,3]' | jq 'contains([2])'
### expect
true
### end

### jq_inside
# Inside check
echo '[2]' | jq 'inside([1,2,3])'
### expect
true
### end

### jq_startswith
# String starts with
echo '"hello world"' | jq 'startswith("hello")'
### expect
true
### end

### jq_endswith
# String ends with
echo '"hello world"' | jq 'endswith("world")'
### expect
true
### end

### jq_ltrimstr
# Left trim string
echo '"hello world"' | jq 'ltrimstr("hello ")'
### expect
"world"
### end

### jq_rtrimstr
# Right trim string
echo '"hello world"' | jq 'rtrimstr(" world")'
### expect
"hello"
### end

### jq_ascii_downcase
# String to lowercase
echo '"HELLO"' | jq 'ascii_downcase'
### expect
"hello"
### end

### jq_ascii_upcase
# String to uppercase
echo '"hello"' | jq 'ascii_upcase'
### expect
"HELLO"
### end

### jq_tonumber
# String to number
echo '"42"' | jq 'tonumber'
### expect
42
### end

### jq_tostring
# Number to string
echo '42' | jq 'tostring'
### expect
"42"
### end

### jq_floor
# Floor function
echo '3.7' | jq 'floor'
### expect
3
### end

### jq_ceil
# Ceiling function
echo '3.2' | jq 'ceil'
### expect
4
### end

### jq_round
# Round function
echo '3.5' | jq 'round'
### expect
4
### end

### jq_abs
# Absolute value
echo '-5' | jq 'abs'
### expect
5
### end

### jq_range
# Range function generates sequence of numbers
jq -n '[range(3)]'
### expect
[
  0,
  1,
  2
]
### end

### jq_nth
# Nth element
echo '[1,2,3,4,5]' | jq 'nth(2)'
### expect
3
### end

### jq_if_then_else
# Conditional
echo '5' | jq 'if . > 3 then "big" else "small" end'
### expect
"big"
### end

### jq_alternative
echo 'null' | jq '.foo // "default"'
### expect
"default"
### end

### jq_try
# Try-catch handles runtime errors gracefully
# .foo on null returns null (not an error), so use error/0 to trigger catch
echo '1' | jq 'try error catch "error"'
### expect
"error"
### end

### jq_recurse
# Recurse descends into nested structures
echo '{"a":{"b":1}}' | jq '[recurse | scalars]'
### expect
[
  1
]
### end

### jq_getpath
# Get value at path
echo '{"a":{"b":1}}' | jq 'getpath(["a","b"])'
### expect
1
### end

### jq_setpath
# Set value at path
echo '{"a":1}' | jq 'setpath(["b"];2)'
### expect
{
  "a": 1,
  "b": 2
}
### end

### jq_del
# Delete a key from an object
echo '{"a":1,"b":2}' | jq 'del(.a)'
### expect
{
  "b": 2
}
### end

### jq_to_entries
# Object to entries
echo '{"a":1,"b":2}' | jq 'to_entries'
### expect
[
  {
    "key": "a",
    "value": 1
  },
  {
    "key": "b",
    "value": 2
  }
]
### end

### jq_from_entries
# Entries to object
echo '[{"key":"a","value":1}]' | jq 'from_entries'
### expect
{
  "a": 1
}
### end

### jq_with_entries
# Transform entries
echo '{"a":1}' | jq 'with_entries(.value += 1)'
### expect
{
  "a": 2
}
### end

### jq_paths
# Get all paths in an object
echo '{"a":{"b":1}}' | jq '[paths]'
### expect
[
  [
    "a"
  ],
  [
    "a",
    "b"
  ]
]
### end

### jq_leaf_paths
# Get paths to leaf (scalar) values
echo '{"a":{"b":1}}' | jq '[leaf_paths]'
### expect
[
  [
    "a",
    "b"
  ]
]
### end

### jq_any
# Any function
echo '[false,true,false]' | jq 'any'
### expect
true
### end

### jq_all
# All function
echo '[true,true,true]' | jq 'all'
### expect
true
### end

### jq_limit
# Limit number of results
echo '[1,2,3,4,5]' | jq '[limit(3;.[])]'
### expect
[
  1,
  2,
  3
]
### end

### jq_until
# Until loop
echo '1' | jq 'until(. >= 5; . + 1)'
### expect
5
### end

### jq_while
# While loop
echo '1' | jq '[while(. < 5; . + 1)]'
### expect
[
  1,
  2,
  3,
  4
]
### end

### jq_input
# input reads next value from stdin
printf '1\n2\n' | jq 'input'
### expect
2
### end

### jq_inputs
# inputs collects all remaining stdin values
printf '1\n2\n3\n' | jq -c '[inputs]'
### expect
[2,3]
### end

### jq_input_with_dot
# input alongside current value
printf '{"a":1}\n{"b":2}\n' | jq -c '[., input]'
### expect
[{"a":1},{"b":2}]
### end

### jq_inputs_empty
# inputs with single value yields empty array
printf '42\n' | jq -c '[inputs]'
### expect
[]
### end

### jq_debug
# Debug passes value through (stderr output not captured)
echo '1' | jq 'debug'
### expect
1
### end

### jq_env
# Shell env vars accessible via env builtin
FOO=bar jq -n 'env.FOO'
### expect
"bar"
### end

### jq_env_missing
# Missing env var returns null
jq -n 'env.NONEXISTENT_VAR_XYZ'
### expect
null
### end

### jq_env_in_pipeline
# env var set via export
export MYVAL=hello; jq -n 'env.MYVAL'
### expect
"hello"
### end

### jq_multiple_filters
# Multiple filters with comma
echo '{"a":1,"b":2}' | jq '.a, .b'
### expect
1
2
### end

### jq_recursive_descent
# Recursive descent
echo '{"a":{"b":1},"c":2}' | jq '.. | numbers'
### expect
1
2
### end

### jq_optional_object_identifier
# Optional object access
echo '{}' | jq '.foo?'
### expect
null
### end

### jq_reduce
# Reduce iterates over values with accumulator
echo '[1,2,3]' | jq 'reduce .[] as $x (0; . + $x)'
### expect
6
### end

### jq_foreach
# Foreach outputs intermediate accumulator values
echo '[1,2,3]' | jq '[foreach .[] as $x (0; . + $x)]'
### expect
[
  1,
  3,
  6
]
### end

### jq_walk
# Walk recursively transforms all values
echo '{"a":[1,2]}' | jq 'walk(if type == "number" then . + 1 else . end)'
### expect
{
  "a": [
    2,
    3
  ]
}
### end

### jq_gsub
# Global string substitution
echo '"hello"' | jq 'gsub("l";"x")'
### expect
"hexxo"
### end

### jq_sub
# Single string substitution
echo '"hello"' | jq 'sub("l";"x")'
### expect
"hexlo"
### end

### jq_test
# Test string against regex
echo '"hello"' | jq 'test("ell")'
### expect
true
### end

### jq_match
# Object keys preserve insertion order (matches real jq exactly).
echo '"hello"' | jq -c 'match("e(ll)o")'
### expect
{"offset":1,"length":4,"string":"ello","captures":[{"offset":2,"length":2,"string":"ll","name":null}]}
### end

### jq_scan
# Scan for all regex matches
echo '"hello hello"' | jq -c '[scan("hel")]'
### expect
["hel","hel"]
### end

### jq_index
# Index function
echo '["a","b","c"]' | jq 'index("b")'
### expect
1
### end

### jq_rindex
# Find last index of element
echo '["a","b","a"]' | jq 'rindex("a")'
### expect
2
### end

### jq_indices
# Find all indices of element
echo '["a","b","a"]' | jq 'indices("a")'
### expect
[
  0,
  2
]
### end

### jq_null_input
# Null input mode allows expressions without stdin input
jq -n '1 + 1'
### expect
2
### end

### jq_exit_status
# Exit status mode sets exit code 1 for null/false output
echo 'null' | jq -e '.'
### exit_code: 1
### expect
null
### end

### jq_tab_indent
# Tab indent mode uses tabs instead of spaces for indentation
echo '{"a":1}' | jq --tab '.'
### expect
{
	"a": 1
}
### end

### jq_join_output
# Join output mode suppresses newlines between and after outputs
echo '["a","b"]' | jq -j '.[]'
printf '\n'
### expect
ab
### end

### jq_version
# Version flag outputs version string
jq --version
### expect
jq-1.8
### end

### jq_version_short
# Short version flag outputs version string
jq -V
### expect
jq-1.8
### end

### jq_file_input
# jq reads from file arguments when provided
mkdir -p /tmp/jqtest
echo '{"a":1}' > /tmp/jqtest/data.json
jq '.' /tmp/jqtest/data.json
### expect
{
  "a": 1
}
### end

### jq_slurp_files
# jq -s slurps multiple file arguments into array
mkdir -p /tmp/jqtest2
echo '{"x":1}' > /tmp/jqtest2/a.json
echo '{"x":2}' > /tmp/jqtest2/b.json
jq -s '.' /tmp/jqtest2/a.json /tmp/jqtest2/b.json
### expect
[
  {
    "x": 1
  },
  {
    "x": 2
  }
]
### end

### jq_combined_flags_rn
# Combined short flags -rn should work like -r -n
jq -rn '"hello"'
### expect
hello
### end

### jq_combined_flags_sc
# Combined short flags -sc should work like -s -c
printf '1\n2\n3\n' | jq -sc 'add'
### expect
6
### end

### jq_arg_binding
# --arg binds a string variable accessible as $name in filter
jq -n --arg greeting hello '"say \($greeting)"'
### expect
"say hello"
### end

### jq_argjson_binding
# --argjson binds a parsed JSON value accessible as $name in filter
jq -n --argjson count 5 '$count + 1'
### expect
6
### end

### jq_empty_input
# Empty input with no flags produces no output
echo '' | jq '.'
### expect
### end

### jq_ndjson
# Multiple JSON values (NDJSON) are each processed separately
printf '{"a":1}\n{"a":2}\n' | jq '.a'
### expect
1
2
### end

### jq_multiple_arg_bindings
# Multiple --arg flags each bind a separate variable
jq -n --arg x hello --arg y world '"[\($x)] [\($y)]"'
### expect
"[hello] [world]"
### end

### jq_argjson_object
# --argjson with a JSON object value
jq -n --argjson obj '{"a":1}' '$obj.a'
### expect
1
### end

### jq_arg_field_assignment
# --arg with field assignment using herestring
jq --arg name "John" '.greeting = "Hello " + $name' <<< '{}'
### expect
{
  "greeting": "Hello John"
}
### end

### jq_argjson_field_assignment
# --argjson with numeric field assignment
jq --argjson count 42 '.total = $count' <<< '{}'
### expect
{
  "total": 42
}
### end

### jq_arg_dynamic_key
# --arg with dynamic key using .[$key]
jq --arg key "name" --arg val "Alice" '.[$key] = $val' <<< '{}'
### expect
{
  "name": "Alice"
}
### end

### jq_combined_flags_snr
# Three combined short flags -snr
jq -snr '"hello"'
### expect
hello
### end

### jq_exit_status_false
# Exit status mode sets exit code 1 for false output
echo 'false' | jq -e '.'
### exit_code: 1
### expect
false
### end

### jq_exit_status_truthy
# Exit status mode sets exit code 0 for truthy output
echo '42' | jq -e '.'
### exit_code: 0
### expect
42
### end

### jq_raw_input
# -R flag: each line treated as string
printf 'hello\nworld\n' | jq -R '.'
### expect
"hello"
"world"
### end

### jq_raw_input_slurp
# -Rs flag: entire input as one string, then split
printf 'a,b\n1,2\n' | jq -Rs 'split("\n") | map(select(length>0))'
### expect
[
  "a,b",
  "1,2"
]
### end

### jq_raw_slurp_empty_stdin
# jq -Rs on empty stdin should produce empty JSON string
printf '' | jq -Rs '.'
### expect
""
### end

### jq_raw_slurp_normal
# jq -Rs on normal input (no regression)
printf 'hello' | jq -Rs '.'
### expect
"hello"
### end

### jq_input_filename_returns_null
# #1486: input_filename compiles and returns null when not reading from files
echo '1' | jq 'input_filename'
### expect
null
### end

### jq_input_line_number_per_input
# input_line_number reports 1-based index of the current input value
# (matches real jq for stdin too — the previous "always 0" stub is gone).
echo '1' | jq 'input_line_number'
### expect
1
### end

### jq_dollar_env_returns_shell_env
# #1486: $ENV variable mirrors the env function output
FOO=bar jq -n '$ENV.FOO'
### expect
"bar"
### end

### jq_object_key_order_preserved
# Real jq keeps object keys in input order (no implicit sort)
echo '{"b":1,"a":2,"c":{"z":1,"y":2}}' | jq -c '.'
### expect
{"b":1,"a":2,"c":{"z":1,"y":2}}
### end

### jq_object_key_order_sort_keys
# -S sorts keys recursively
echo '{"b":1,"a":2,"c":{"z":1,"y":2}}' | jq -S -c '.'
### expect
{"a":2,"b":1,"c":{"y":2,"z":1}}
### end

### jq_object_key_order_del
# del keeps the remaining keys in place
echo '{"users":[1],"meta":{"x":1},"id":3}' | jq -c 'del(.meta)'
### expect
{"users":[1],"id":3}
### end

### jq_object_duplicate_key
# Duplicate key: last value wins, first position kept
echo '{"a":1,"b":2,"a":3}' | jq -c '.'
### expect
{"a":3,"b":2}
### end

### jq_argjson_key_order
# --argjson and --slurpfile values keep key order too
echo '{"z":1,"y":2}' > /tmp/kv.json
jq -nc --argjson v '{"q":1,"p":2}' --slurpfile s /tmp/kv.json '[$v, $s]'
### expect
[{"q":1,"p":2},[{"z":1,"y":2}]]
### end

### jq_del_takes_every_path_from_the_value_before
echo '[0,1,2,3,4]' | jq -c 'del(.[0,1]), del(.[1,0]), del(.[0:2],.[3]), del(.[-1],.[0]), del(.[0],.[0]), del(first,last)'
echo '[[1,2,3],[4,5]]' | jq -c 'del(.[][0,1]), del(.[1][0],.[1]), del(.[0][1:][0]), delpaths([[0],[1]])'
echo '{"todos":[{"id":1},{"id":2},{"id":3},{"id":4}]}' | jq -c 'del(.todos[1,2]), del(.todos[] | select(.id < 3))'
echo '[0,1,2,3,4]' | jq -c 'del(.[1:],.[0]), del(.[3:1]), del(.[-9]), del(.[9]), del(.[1.5:3.2]), del(empty), del(.)'
### expect
[2,3,4]
[2,3,4]
[2,4]
[1,2,3]
[1,2,3,4]
[1,2,3]
[[3],[]]
[[1,2,3]]
[[1,3],[4,5]]
[]
{"todos":[{"id":1},{"id":4}]}
{"todos":[{"id":3},{"id":4}]}
[]
[0,1,2,3,4]
[0,1,2,3,4]
[0,1,2,3,4]
[0,4]
[0,1,2,3,4]
null
### end

### jq_del_keeps_the_order_and_adds_nothing
echo '{"a":1,"b":2,"c":3,"d":[1,null]}' | jq -c 'del(.a), del(.a,.c), del(.x.y), del(.d[5].x), del(.d[1].x), delpaths([["d",9,"x"]])'
### expect
{"b":2,"c":3,"d":[1,null]}
{"b":2,"d":[1,null]}
{"a":1,"b":2,"c":3,"d":[1,null]}
{"a":1,"b":2,"c":3,"d":[1,null]}
{"a":1,"b":2,"c":3,"d":[1,null]}
{"a":1,"b":2,"c":3,"d":[1,null]}
### end

### jq_delpaths_errors
echo '{"a":1,"d":[1]}' | jq -c 'delpaths(["a"], 1, [["a",0]], [[0]], [["d","x"]], [["d",{"a":1}]])?, "ok"'
for f in 'delpaths(["a"])' 'delpaths(1)' 'delpaths([["a",0]])' 'delpaths([[0]])' 'delpaths([["d","x"]])'; do
echo '{"a":1,"d":[1]}' | jq "try $f catch ."; done
### expect
"ok"
"Path must be specified as array, not string"
"Paths must be specified as an array"
"Cannot delete fields from number"
"Cannot delete number field of object"
"Cannot delete string element of array"
### end

### jq_pick_from_arrays
echo '{"a":[1,{"x":2,"y":3}],"b":4}' | jq -c 'pick(.a[1].x), pick(.b,.a[0]), pick(.a[0:1]), pick(.zz)'
echo '[1,2,3]' | jq -c 'pick(first), pick(.[1]), try pick(.[-1]) catch .'
### expect
{"a":[null,{"x":2}]}
{"b":4,"a":[1]}
{"a":[1]}
{"zz":null}
[1]
[null,2]
"Out of bounds negative array index"
### end

### jq_index_and_join
echo '[{"id":1,"v":"a"},{"id":2,"v":"b"}]' | jq -c 'INDEX(.id), INDEX(.[]; .v), [JOIN({"1":"x"}; .[]; .id | tostring)], JOIN({"2":"y"}; .id | tostring)'
echo '[1,2]' | jq -c '[JOIN({"1":5}; .[]; tostring; .[1])]'
### expect
{"1":{"id":1,"v":"a"},"2":{"id":2,"v":"b"}}
{"a":{"id":1,"v":"a"},"b":{"id":2,"v":"b"}}
[[{"id":1,"v":"a"},"x"],[{"id":2,"v":"b"},null]]
[[{"id":1,"v":"a"},null],[{"id":2,"v":"b"},"y"]]
[5,null]
### end

### jq_format_by_name
echo '[1,"a b"]' | jq -r 'format("csv","tsv","sh","json","html","base64"), (try format("zz") catch .)'
### expect
1,"a b"
1	a b
1 'a b'
[1,"a b"]
[1,&quot;a b&quot;]
WzEsImEgYiJd
zz is not a valid format
### end
