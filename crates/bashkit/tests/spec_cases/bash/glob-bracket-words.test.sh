# Which words with `[` are file patterns. Expected output is from bash 5.2.

### pattern_bracket_unclosed_nullglob
# A lone [ is no pattern, so nullglob keeps the word
rm -rf /tmp/gb0; mkdir -p /tmp/gb0; cd /tmp/gb0; touch ab 'x[' 'x[y'; shopt -s nullglob
echo 1 [ x
echo 2 [a a[b ][ ]a[ {[,a}
v='[ z' w='[z]'; echo 3 $v $w
command [ a = a ]; echo 4 $?
for i in [ [z]; do echo 5 $i; done
### expect
1 [ x
2 [a a[b ][ ]a[ [ a
3 [ z
4 0
5 [
### end

### pattern_bracket_slash_nullglob
# A bracket expression does not cross a slash
rm -rf /tmp/gb1; mkdir -p /tmp/gb1; cd /tmp/gb1; touch ab 'x[' 'x[y'; shopt -s nullglob
echo 1 [a/b] x[a/b]y [/] [a/
echo 2 \[a] [\]a [a"]"
echo 3 [!] [zz] [a]b[
### expect
1 [a/b] x[a/b]y [/] [a/
2 [a] []a [a]
3
### end

### pattern_bracket_beside_real_pattern
# A lone [ next to a real pattern names a file
rm -rf /tmp/gb2; mkdir -p /tmp/gb2; cd /tmp/gb2; touch ab 'x[' 'x[y'; shopt -s nullglob
echo 1 [ab]* x[ x[* ./x[*
mkdir 'd['; touch 'd[/f'; echo 2 d[/*
### expect
1 ab x[ x[ x[y ./x[ ./x[y
2 d[/f
### end

### pattern_bracket_failglob
# failglob does not refuse a lone [
rm -rf /tmp/gb3; mkdir -p /tmp/gb3; cd /tmp/gb3; touch ab 'x[' 'x[y'; shopt -s nullglob
shopt -u nullglob; shopt -s failglob
echo 1 [ a[b [a/b]
### expect
1 [ a[b [a/b]
### end

### bracket_command_without_end
# The error of [ without its ] is named and has bash's quotes
[ a 2>&1 | sed 's/.*: \[/[/'
command [ a = a 2>/dev/null; echo $?
### expect
[: missing `]'
2
### end
