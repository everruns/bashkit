# Process substitutions as array elements
# Expected output recorded from bash 5.2.21.

### with_an_argument
y=(<(echo hi)); echo ${#y[@]}; cat ${y[0]}
### expect
1
### exit_code: 1
### end

### among_other_elements
y=(a <(echo hi there) b); echo ${#y[@]} ${y[2]}; cat "${y[1]}"
### expect
3 b
### exit_code: 1
### end

### inside_a_word
y=(a<(echo hi)b c); echo ${#y[@]} ${y[0]//[0-9]/N}; y=("q"<(case a in a) echo x;; esac)'r' "s"); echo ${#y[@]}
### expect
2 a/dev/fd/NNb
2
### end

### with_a_key
y=([1]=<(echo hi) [4]=z); echo ${!y[@]}; declare -A m=([k]=<(echo a) [j]=1); echo ${#m[@]}
### expect
1 4
2
### end

### in_declare_and_local
declare -a y=(<(echo a) <(echo b)); cat "${y[@]}"; f() { local -a z=(<(echo in f) 2); cat ${z[0]}; echo ${#z[@]}; }; f
### expect
2
### end

### nested
y=(<(cat <(echo deep) <(echo er))); cat ${y[0]}; cat $(y=(<(echo n)); echo /dev/null); echo end
### expect
end
### end
