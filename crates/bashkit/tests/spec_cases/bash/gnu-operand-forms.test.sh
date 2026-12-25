### tail_obsolete_single_operand
echo a >a; echo b >b
tail -1 a b 2>/dev/null; echo $?
tail -1 -- a
tail -q -n 1 a b
### expect
1
a
a
b
### end

### stat_terse_fields
printf abc >item
chmod 644 item
stat -t item | awk '{print NF,$1,$2,$4}'
stat -t -c %s item
### expect
16 item 3 81a4
3
### end
