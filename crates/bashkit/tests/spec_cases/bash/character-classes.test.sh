### character_class_cleans_a_file_name
LC_ALL=C.UTF-8
f='Müller Straße (Größe 3).pdf'
echo "${f//[^[:alnum:].]/_}"
# Long values take another way through the matcher.
long="$f $f $f $f"
echo "${long//[^[:alnum:].]/_}"
### expect
Müller_Straße__Größe_3_.pdf
Müller_Straße__Größe_3_.pdf_Müller_Straße__Größe_3_.pdf_Müller_Straße__Größe_3_.pdf_Müller_Straße__Größe_3_.pdf
### end

### character_class_prefix_and_suffix
LC_ALL=C.UTF-8
shopt -s extglob
x='üöä„123“'
echo "${x#[[:alpha:]]} ${x##+([[:alpha:]])} ${x%[[:punct:]]} ${x%%[[:punct:]]*}"
long=$x$x$x$x
echo "${long##+([[:alpha:]])}"
echo "${long%[[:alpha:]]*}"
### expect
öä„123“ „123“ üöä„123 üöä
„123“üöä„123“üöä„123“üöä„123“
üöä„123“üöä„123“üöä„123“üö
### end

### character_class_members
# The same answer in [[ == ]], [[ =~ ]], case and ${v//}
LC_ALL=C.UTF-8
for c in ü Ü ß é 日 € „ $'\u3000' $'\u00a0' a A 1 - ' '; do
  names=
  for name in alnum alpha blank cntrl digit graph lower print punct space upper xdigit; do
    n=0
    [[ $c == [[:$name:]] ]] && ((n += 1))
    [[ $c == [^[:$name:]] ]] || ((n += 1))
    [[ $c =~ ^[[:$name:]]$ ]] && ((n += 1))
    [[ $c =~ ^[^[:$name:]]$ ]] || ((n += 1))
    case $c in [[:$name:]]) ((n += 1)) ;; esac
    [[ ${c//[[:$name:]]/} == '' ]] && ((n += 1))
    case $n in 6) names+=" $name" ;; 0) ;; *) names+=" $name?$n" ;; esac
  done
  echo "($c)$names"
done
### expect
(ü) alnum alpha graph lower print
(Ü) alnum alpha graph print upper
(ß) alnum alpha graph lower print
(é) alnum alpha graph lower print
(日) alnum alpha graph print
(€) graph print punct
(„) graph print punct
(　) blank print space
( ) graph print punct
(a) alnum alpha graph lower print xdigit
(A) alnum alpha graph print upper xdigit
(1) alnum digit graph print xdigit
(-) graph print punct
( ) blank print space
### end

### character_class_next_to_other_members
LC_ALL=C.UTF-8
[[ ü-_ =~ ^[[:alpha:]_-]+$ ]]; echo $?
[[ ü-ö =~ ^[-[:alpha:]]+$ ]]; echo $?
[[ ü] =~ ^[][:alpha:]]+$ ]]; echo $?
[[ ü =~ ^[^]x[:alpha:]]$ ]]; echo $?
[[ ü == [][:alpha:]-] ]]; echo $?
[[ ü. =~ ^([[:alpha:]])([[:punct:]])$ ]]; echo "${BASH_REMATCH[1]} ${BASH_REMATCH[2]}"
### expect
0
0
0
1
0
ü .
### end

### character_class_counted_in_a_regex
LC_ALL=C.UTF-8
[[ Müller =~ ^[[:alnum:]]{1,255}$ ]]; echo $?
[[ Müller! =~ ^[[:alnum:]]{1,255}$ ]]; echo $?
### expect
0
1
### end

### character_class_many_different_characters
LC_ALL=C.UTF-8
v=
for ((i = 0; i < 100; i++)); do printf -v c "\\u$(printf %x $((0x4e00 + i)))"; v+=$c; done
x=${v//[[:alpha:]]/}; echo "${#v} ${#x}"
x=${v//[[:punct:]]/}; echo "${#x}"
[[ $v =~ ^[[:alpha:]]+$ ]]; echo $?
### expect
100 0
100
0
### end

### character_range_is_by_code_point
LC_ALL=C.UTF-8
for c in ü z; do
  [[ $c == [a-z] ]]; echo -n "$? "
  [[ $c =~ [a-z] ]]; echo -n "$? "
  [[ $c == [à-ü] ]]; echo $?
done
### expect
1 1 0
0 0 1
### end

### character_class_in_file_names
export LC_ALL=C.UTF-8
cd "$(mktemp -d)"
touch ü.x Ä.x a.x 1.x €.x
echo [[:alpha:]].x
echo [^[:alpha:]].x
echo [[:upper:]]*
find . -name '[[:punct:]].x'
### expect
a.x Ä.x ü.x
1.x €.x
Ä.x
./€.x
### end

### character_class_c_locale_is_ascii
v='Müller 1€'
for LC_ALL in C POSIX C.UTF-8; do
  [[ ü == [[:alpha:]] ]]; echo -n "$? "
  [[ ü =~ [[:alpha:]] ]]; echo -n "$? "
  echo "${v//[[:alpha:]]/} ${v//[[:punct:]]/}"
done
LC_ALL= LC_CTYPE=C
[[ ü == [[:alpha:]] ]]; echo $?
### expect
1 1 ü 1€ Müller 1€
1 1 ü 1€ Müller 1€
0 0  1€ Müller 1
1
### end

### character_class_utf8_without_a_locale
### bash_diff: bash falls back to the C locale
unset LC_ALL LC_CTYPE LANG
[[ ü == [[:alpha:]] ]]; echo $?
### expect
0
### end

### character_class_c_locale_replaces_characters
### bash_diff: bash works on bytes in the C locale and prints M__ller
LC_ALL=C
v=Müller
echo "${v//[^[:alnum:]]/_}"
### expect
M_ller
### end

### character_class_nocasematch
LC_ALL=C.UTF-8
shopt -s nocasematch
for c in ü Ü a A; do
  [[ $c =~ [[:lower:]] ]]; echo -n "$? "
  [[ $c =~ [[:upper:]] ]]; echo -n "$? "
  # A shell pattern keeps the case of a class, also in a long value.
  [[ $c == [[:lower:]] ]]; echo -n "$? "
  x=$c$c$c$c$c$c$c$c$c$c$c$c$c$c$c$c$c$c$c$c; x=$x$x$x$x
  x=${x//[[:lower:]]/}; echo ${#x}
done
### expect
0 0 0 0
0 0 1 80
0 0 0 0
0 0 1 80
### end

### character_class_nocasematch_next_to_other_members
# Only the other members ignore case, in a short value and in a long one.
LC_ALL=C.UTF-8
shopt -s nocasematch
for s in 'AaÜü_xX' 'AaÜü_xXAaÜü_xXAaÜü_xXAaÜü_xXAaÜü_xXAaÜü_xXAaÜü_xXAaÜü_xX'; do
  echo "${s//[[:lower:]x]/-} ${s//[^[:lower:]x]/-}"
  [[ $s == *[[:digit:]ü]xX ]]; echo $?
done
### expect
A-Ü-_-- -a-ü-xX
1
A-Ü-_--A-Ü-_--A-Ü-_--A-Ü-_--A-Ü-_--A-Ü-_--A-Ü-_--A-Ü-_-- -a-ü-xX-a-ü-xX-a-ü-xX-a-ü-xX-a-ü-xX-a-ü-xX-a-ü-xX-a-ü-xX
1
### end

### nocasematch_letters_outside_of_ascii
LC_ALL=C.UTF-8
shopt -s nocasematch
[[ MÜLLER == müller ]]; echo $?
[[ MÜLLER == m[ä-ü]* ]]; echo $?
[[ MÜLLER == m[ö]* ]]; echo $?
case É in é) echo same ;; esac
LC_ALL=C
[[ MÜLLER == müller ]]; echo $?
### expect
0
0
1
same
1
### end
