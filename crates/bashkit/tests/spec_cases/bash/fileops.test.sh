### mkdir_simple
# Create a directory
mkdir /tmp/testdir
[ -d /tmp/testdir ] && echo ok
### expect
ok
### end

### mkdir_recursive
# Create nested directories with -p
mkdir -p /tmp/a/b/c
[ -d /tmp/a/b/c ] && echo ok
### expect
ok
### end

### mkdir_exists_with_p
# mkdir -p on existing directory should not error
mkdir -p /tmp
echo $?
### expect
0
### end

### touch_create
# Create empty file with touch
touch /tmp/newfile
[ -f /tmp/newfile ] && echo ok
### expect
ok
### end

### rm_file
# Remove a file
echo content > /tmp/toremove
rm /tmp/toremove
[ -f /tmp/toremove ] && echo exists || echo removed
### expect
removed
### end

### rm_force
# rm -f should not error on nonexistent
rm -f /tmp/nonexistent
echo $?
### expect
0
### end

### cp_file
# Copy a file
echo original > /tmp/source
cp /tmp/source /tmp/dest
cat /tmp/dest
### expect
original
### end

### mv_file
# Move a file
echo content > /tmp/oldname
mv /tmp/oldname /tmp/newname
[ -f /tmp/oldname ] && echo old_exists || echo old_gone
[ -f /tmp/newname ] && echo new_exists || echo new_missing
### expect
old_gone
new_exists
### end

### chmod_octal
# Change file permissions
touch /tmp/script
chmod 755 /tmp/script
echo $?
### expect
0
### end

### rm_nonexistent_error
# rm without -f should error on nonexistent
rm /tmp/does_not_exist_at_all 2>/dev/null
echo $?
### expect
1
### end

### mkdir_nested_error
# mkdir without -p should error on nested path
mkdir /tmp/nonexistent_parent/child 2>/dev/null
echo $?
### expect
1
### end

### cp_missing_source
# cp with missing source should error
cp /tmp/source_not_here /tmp/dest 2>/dev/null
echo $?
### expect
1
### end

### mv_missing_source
# mv with missing source should error
mv /tmp/source_not_here /tmp/dest 2>/dev/null
echo $?
### expect
1
### end

### touch_multiple
# touch can create multiple files
touch /tmp/file1 /tmp/file2 /tmp/file3
[ -f /tmp/file1 ] && [ -f /tmp/file2 ] && [ -f /tmp/file3 ] && echo ok
### expect
ok
### end

### chmod_missing_file
# chmod on missing file should error
chmod 644 /tmp/missing_file_here 2>/dev/null
echo $?
### expect
1
### end

### mkdir_on_existing_file
# mkdir should fail when file exists at path
echo test > /tmp/existingfile
mkdir /tmp/existingfile 2>/dev/null
echo $?
### expect
1
### end

### mkdir_p_on_existing_file
# mkdir -p should also fail when file exists at path
echo test > /tmp/existingfile2
mkdir -p /tmp/existingfile2 2>/dev/null
echo $?
### expect
1
### end

### redirect_to_directory
# Writing to directory should fail
mkdir -p /tmp/existingdir
echo test > /tmp/existingdir 2>/dev/null
echo $?
### expect
1
### end

### append_to_directory
# Appending to directory should fail
mkdir -p /tmp/appenddir
echo test >> /tmp/appenddir 2>/dev/null
echo $?
### expect
1
### end

### cat_redirect_to_directory
# cat redirect to directory should fail
mkdir -p /tmp/catdir
cat <<< "test" > /tmp/catdir 2>/dev/null
echo $?
### expect
1
### end

### touch_existing_directory
# touch on existing directory should succeed (updates mtime)
mkdir -p /tmp/touchdir
touch /tmp/touchdir
echo $?
### expect
0
### end

### touch_t_sets_file_mtime
# touch -t should set the file mtime
echo "test" > /tmp/touch_timestamp.txt
touch -t 202604061200.00 /tmp/touch_timestamp.txt
date -r /tmp/touch_timestamp.txt +%Y%m%d%H%M.%S
### expect
202604061200.00
### end

### mktemp_creates_file
# mktemp creates a temp file and prints its path
f=$(mktemp)
[ -f "$f" ] && echo "ok"
### expect
ok
### end

### mktemp_in_tmp
# mktemp creates file under /tmp
f=$(mktemp)
echo "$f" | grep -q "^/tmp/" && echo "in_tmp"
### expect
in_tmp
### end

### mktemp_directory
# mktemp -d creates a directory
d=$(mktemp -d)
[ -d "$d" ] && echo "ok"
### expect
ok
### end

### mktemp_template
# mktemp with template replaces XXXXXX
f=$(mktemp /tmp/myapp.XXXXXX)
echo "$f" | grep -q "^/tmp/myapp\." && echo "matched"
[ -f "$f" ] && echo "exists"
### expect
matched
exists
### end

### mktemp_dir_template
# mktemp -d with template
d=$(mktemp -d /tmp/mydir.XXXXXX)
echo "$d" | grep -q "^/tmp/mydir\." && echo "matched"
[ -d "$d" ] && echo "exists"
### expect
matched
exists
### end

### mktemp_unique
# mktemp creates unique names
f1=$(mktemp)
f2=$(mktemp)
[ "$f1" != "$f2" ] && echo "unique"
### expect
unique
### end

### mktemp_p_flag
# mktemp -p uses specified directory
### bash_diff
mkdir -p /tmp/custom
f=$(mktemp -p /tmp/custom)
echo "$f" | grep -q "^/tmp/custom/" && echo "in_custom"
[ -f "$f" ] && echo "exists"
### expect
in_custom
exists
### end

### touch_date_reference_nocreate
rm -rf /tmp/tdr && mkdir -p /tmp/tdr && cd /tmp/tdr
TZ=UTC touch -d '2001-02-03 04:05:06' old
TZ=UTC date -r old '+%Y-%m-%d %H:%M:%S' 2>/dev/null || stat -c %Y old
touch -r old copy
[ old -nt copy ] || [ copy -nt old ] || echo same-mtime
touch -c missing; ls missing 2>/dev/null || echo not-created
touch -cm --date=@0 old; TZ=UTC date -r old +%Y
touch -t 200102030405.06 stamp; TZ=UTC date -r stamp '+%m/%d %H:%M:%S'
touch --bogus 2>/dev/null; echo rc=$?
### expect
2001-02-03 04:05:06
same-mtime
not-created
1970
02/03 04:05:06
rc=1
### end

### cp_recursive_tree
# cp -r copies a tree, refuses to copy into itself, and skips dirs without -r
rm -rf /tmp/cpr && mkdir -p /tmp/cpr/a/b && cd /tmp/cpr
echo x > a/b/f; ln -s f a/b/l
cp -r a c; cat c/b/f; readlink c/b/l
cp -R a c; ls c
cp -r a/ a/z 2>&1; echo "exit=$?"
mkdir q; cp q q2 2>&1; echo "exit=$?"
### expect
x
f
a
b
cp: cannot copy a directory, 'a/', into itself, 'a/z'
exit=1
cp: -r not specified; omitting directory 'q'
exit=1
### end

### rmdir_verbose_parents
# rmdir -v reports each removal; -p walks the operand's prefixes
rm -rf /tmp/rmv && mkdir -p /tmp/rmv/a/b/c /tmp/rmv/x/y && cd /tmp/rmv
rmdir -v a/b/c; ls a
rmdir -pv x/y
touch a/b/f; rmdir a/b 2>&1; rmdir --ignore-fail-on-non-empty a/b; echo "exit=$?"
### expect
rmdir: removing directory, 'a/b/c'
b
rmdir: removing directory, 'x/y'
rmdir: removing directory, 'x'
rmdir: failed to remove 'a/b': Directory not empty
exit=0
### end

### mktemp_template_rules
# mktemp replaces the trailing X run, keeps a relative template relative
# (stderr dropped: GNU quotes the template with locale quotes)
rm -rf /tmp/mkt && mkdir -p /tmp/mkt && cd /tmp/mkt
mktemp fooXXXX | grep -c '^foo[A-Za-z0-9]\{4\}$'
mktemp -u -p /tmp/mkt barXXX.txt | grep -c '^/tmp/mkt/bar...\.txt$'
mktemp fooXX 2>/dev/null; echo "exit=$?"
mktemp -q -p /nonexist fooXXX; echo "exit=$?"
### expect
1
1
exit=1
exit=1
### end

### cp_no_clobber_skips_existing
# cp -n leaves an existing destination alone (status 0); --no-clobber too
echo a > f; echo b > g; cp -n g f; echo $?; cat f; cp --no-clobber g f; cat f; cp -n g new; cat new
### expect
0
a
a
b
### end

### ls_almost_all
# -A shows dotfiles but never . or ..
mkdir -p /tmp/lsA && cd /tmp/lsA
touch .hid vis
ls -A
ls -A | wc -l
### expect
.hid
vis
2
### end

### stat_format_mtime_epoch
# %Y is the modification time in seconds since the epoch
cd /tmp && touch -d @1000000000 mt-old && touch -d @1041379200 mt-new
stat -c '%n %Y' mt-old
[ "$(stat -c %Y mt-old)" -lt "$(stat -c %Y mt-new)" ] && echo older
### expect
mt-old 1000000000
older
### end

### mv_no_clobber_keeps_existing
# mv -n and --update=none leave an existing file alone and move the others
mkdir d; echo old > d/a; echo old > c; echo A > a; echo B > b
mv -n a b d; cat a d/a d/b
mv --no-clobber a c; mv -n --update=all a c; mv --update=none a c; cat a c
### expect
A
old
B
A
old
### end

### mv_cp_update_none_beats_force
### bash_diff: needs coreutils 9.6; from 9.3 to 9.5 a later -f overwrites, a bug by its NEWS
echo A > a; echo B > b
mv --update=none -f a b; cp --update=none -f a b; cat a b
### expect
A
B
### end

### mv_last_of_force_interactive_no_clobber_wins
echo old > f; echo 1 > a
mv -f -n a f; mv -i -n a f; cat a f
mv -n -i a f 2>&1 </dev/null; echo " $?"; mv -f -i a f 2>&1 </dev/null; echo " $?"
mv -n -f a f; cat f; ls
### expect
1
old
mv: overwrite 'f'?  1
mv: overwrite 'f'?  1
1
f
### end

### mv_interactive_reads_the_answer
# a line that starts with y is yes; anything else and the end of input are no
mkdir d; for f in a b c d/a d/b d/c; do echo $f > $f; done
printf 'no\nYes\n' | mv -i a b c d 2>&1; echo " $?"; cat d/*; ls
mv -i a new </dev/null; echo $?
### expect
mv: overwrite 'd/a'? mv: overwrite 'd/b'? mv: overwrite 'd/c'?  1
d/a
b
d/c
a
c
d
0
### end

### mv_interactive_leaves_the_rest_of_stdin
# only the answer is read from a file that the loop reads too
for f in a b d; do echo $f > $f; done
printf 'a\ny\nb\nn\nd\n' > list
while read -r f; do echo "[$f]"; [ $f = d ] || mv -i $f d 2>/dev/null; done < list; cat d; ls
### expect
[a]
[b]
[d]
a
b
d
list
### end

### mv_update_keeps_newer
echo old > o; echo new > n; touch -d @1000000000 o; touch -d @1100000000 n
mv -u o n; mv --update o n; mv --update=older o n; cat o n
mv -iu o n </dev/null; mv -u n o; cat o; ls
echo x > p; touch -d @1000000000 p; mv --update=all p o; cat o
### expect
old
new
new
o
x
### end

### mv_target_directory
mkdir d e; echo A > a; echo B > b; echo C > c
mv -t d a; mv -vtd b; mv --target-directory=d -T c 2>&1; echo $?
mv -t nope c 2>&1; mv -t c d/a 2>&1; mv -t d -t e c 2>&1; ls . d
### expect
renamed 'b' -> 'd/b'
mv: cannot combine --target-directory (-t) and --no-target-directory (-T)
1
mv: target directory 'nope': No such file or directory
mv: target directory 'c': Not a directory
mv: multiple target directories specified
.:
c
d
e

d:
a
b
### end

### mv_no_target_directory
mkdir d e; echo A > a; echo B > d/b
mv -T a d 2>&1 | sed "s/ 'a'$//"; echo ${PIPESTATUS[0]}; mv -Tv d e; ls . e
### expect
mv: cannot overwrite directory 'd' with non-directory
1
renamed 'd' -> 'e'
.:
a
e

e:
b
### end

### mv_verbose_names_what_moved
mkdir d; echo A > a; echo B > b; echo old > d/b
mv -v a b d/; mv -vn d/a d/b; mv -v nope d 2>&1
### expect
renamed 'a' -> 'd/a'
renamed 'b' -> 'd/b'
mv: cannot stat 'nope': No such file or directory
### end

### mv_update_none_fail
### bash_diff: needs coreutils 9.5
echo A > a; echo B > b
mv --update=none-fail a b 2>&1; echo $?; mv --update=some a b 2>&1; cat a b
### expect
mv: not replacing 'b'
1
mv: invalid argument 'some' for '--update'
Valid arguments are:
  - 'all'
  - 'none'
  - 'none-fail'
  - 'older'
Try 'mv --help' for more information.
A
B
### end

### mv_cp_refuse_what_they_do_not_do
### bash_diff: bashkit has none of these options
mkdir d; echo A > a; echo B > b
for o in -b --backup=numbered '-S .bak'; do mv $o a b 2>&1; cp $o a b 2>&1; done
cp --attributes-only a b 2>&1; cp --parents a d 2>&1; cp --remove-destination a b 2>&1
echo $?; cat a b; ls d
### expect
mv: --backup: option not supported by bashkit
cp: --backup: option not supported by bashkit
mv: --backup: option not supported by bashkit
cp: --backup: option not supported by bashkit
mv: --suffix: option not supported by bashkit
cp: --suffix: option not supported by bashkit
cp: --attributes-only: option not supported by bashkit
cp: --parents: option not supported by bashkit
cp: --remove-destination: option not supported by bashkit
1
A
B
### end

### cp_interactive_reads_the_answer
# cp -f does not undo -i; in a tree every existing file has its question.
# sed: cp 9.4 of Debian and Ubuntu warns about -n.
mkdir d; echo A > a; echo B > b; echo 1 > d/x; cp -r d e
cp -i -f a b 2>&1 </dev/null; echo " $?"; cat b
cp -n -i a b 2>&1 <<< y | sed '/^cp: warning: /d'; echo " ${PIPESTATUS[0]}"; cat b
echo 3 > d/x; echo 4 > d/y; echo n | cp -ri d/. e 2>&1; echo " $?"; cat e/x e/y
### expect
cp: overwrite 'b'?  1
B
cp: overwrite 'b'?  0
A
cp: overwrite 'e/./x'?  1
1
4
### end

### cp_interactive_asks_in_the_order_of_names
### bash_diff: cp asks in the order that the filesystem lists
mkdir d; for f in c a d b; do echo old > d/$f; done; cp -r d e
for f in d/*; do echo new > $f; done
printf 'y\nn\ny\n' | cp -ri d/. e 2>&1; echo; cat e/*
### expect
cp: overwrite 'e/./a'? cp: overwrite 'e/./b'? cp: overwrite 'e/./c'? cp: overwrite 'e/./d'? 
new
old
new
old
### end

### cp_update_keeps_newer
mkdir d e; echo old > d/f; echo new > e/f; echo g > d/g
touch -d @1000000000 d/f; touch -d @1100000000 e/f
cp -u d/f e; cp -u d/f e/f; cp -ru d/. e; cat e/f e/g; cp -u e/f d; cat d/f
### expect
new
g
new
### end

### cp_target_directory
mkdir d e; echo A > a; echo B > b; echo X > d/x
cp -t d a; cp -td a b; cat b; cp -T a d 2>&1 | sed "s/ 'a'$//"; echo ${PIPESTATUS[0]}; cp -rT d e; ls d e
### expect
B
cp: cannot overwrite directory 'd' with non-directory
1
d:
a
b
x

e:
a
b
x
### end

### mv_cp_name_the_file_that_a_directory_refuses
### bash_diff: coreutils before 9.5 do not name 'a'; the cases that cut it off are compared
mkdir d; ln -s d ld; echo A > a
mv -T a d 2>&1; mv -T a ld/ 2>&1; cp -T a d 2>&1
### expect
mv: cannot overwrite directory 'd' with non-directory 'a'
mv: cannot overwrite directory 'ld/' with non-directory 'a'
cp: cannot overwrite directory 'd' with non-directory 'a'
### end

### cp_links_do_not_replace
# cp -l and -s refuse an existing file, also with -u; a yes to -i replaces for -l
echo A > a; echo B > b; echo old > o; touch -d @1000000000 o
cp -l a b 2>&1; cp -s a b 2>&1; cp -lu a o 2>&1; cp -lu o a; echo $?; cat a b o
cp -li a b </dev/null 2>/dev/null; cat b; echo y | cp -li a b 2>/dev/null; cat b; cp -lf a o; cat o
### expect
cp: cannot create hard link 'b' to 'a': File exists
cp: cannot create symbolic link 'b' to 'a': File exists
cp: cannot create hard link 'o' to 'a': File exists
0
A
B
old
B
A
A
### end

### cp_links_do_not_write_through_a_link
### bash_diff: GNU replaces the link; bashkit has no hard links and refuses
echo A > a; echo B > b; ln -s a l; mkdir s e; echo S > s/f; ln -s ../a e/f
echo y | cp -li b l 2>&1; cp -lf b l 2>&1; cp -sf b l 2>&1; cp -rlf s/. e 2>/dev/null
echo $?; cat a; readlink l e/f
### expect
cp: replacing the link 'l' with -l or -s is not supported by bashkit
cp: replacing the link 'l' with -l or -s is not supported by bashkit
cp: replacing the link 'l' with -l or -s is not supported by bashkit
1
A
a
../a
### end

### link_with_a_slash_as_source_replaces_nothing
# `rel/` is a directory, so the link must not take the place of another file
mkdir r1 r2 e; ln -s r1 rel; ln -s r2 current; echo keep > e/rel
cp -aT rel/ current 2>/dev/null; echo $?; mv -T rel/ current 2>/dev/null; echo $?
cp -r rel/ e 2>/dev/null; echo $?; mv rel/ e 2>/dev/null; echo $?
readlink current rel; cat e/rel
### expect
1
1
1
1
r2
r1
keep
### end

### cp_tree_onto_a_dot_below_a_link
mkdir s d; echo S > s/f; ln -s d l; cd l
cp -rT ../s . && cat f; cp -rT ../s ./ && ls ../d
### expect
S
f
### end

### cp_tree_puts_no_link_in_place_of_a_directory
mkdir d dst src src/q; echo d > d/f; echo old > dst/f; ln -s d ld
cp -aT ld dst 2>/dev/null; echo $?; cat dst/f
mkdir e; ln -s ../d src/s; mkdir e/s; echo keep > e/s/f; cp -r src/. e 2>/dev/null; echo $?; cat e/s/f; ls e
cp -r ld ld; cp -a ld ld 2>/dev/null; cat ld/f
### expect
1
old
1
keep
q
s
d
### end

### cp_tree_does_not_write_through_a_link_to_a_directory
mkdir d src src/sub e; echo old > d/f; echo new > src/f; echo new > src/sub/f; ln -s d ld; ln -s ../d e/sub
cp -rT src ld 2>/dev/null; echo $?; cat d/f
cp -r src/sub e 2>/dev/null; echo $?; cat d/f
cp -r src/. ld; cat d/f; cp -rT src/sub ld/; ls d
### expect
1
old
1
old
new
f
sub
### end

### mv_cp_do_not_overwrite_what_they_made
mkdir s d e; echo 1 > a; echo 2 > s/a
cp a s/a e 2>&1; echo $?; cat e/a; cp a a e 2>/dev/null; echo $?
mv a s/a d 2>&1; echo $?; cat d/a s/a
### expect
cp: will not overwrite just-created 'e/a' with 's/a'
1
1
0
mv: will not overwrite just-created 'd/a' with 's/a'
1
1
2
### end

### mv_no_target_directory_with_a_slash
# `ld/` is the directory that the link names
mkdir d; ln -s d ld; echo A > a
mv -T a ld/ 2>&1 | sed "s/ 'a'$//"; echo ${PIPESTATUS[0]}; readlink ld; cat a
### expect
mv: cannot overwrite directory 'ld/' with non-directory
1
d
A
### end

### rm_interactive_reads_the_answer
echo A > a; echo B > b; : > c; ln -s a l; mkdir d
printf 'y\nn\ny\ny\ny\n' | rm -id a b c l d 2>&1; echo " $?"; ls
rm -i b </dev/null 2>/dev/null; echo $?; rm -fi b </dev/null 2>/dev/null; ls; rm -if b; ls
### expect
rm: remove regular file 'a'? rm: remove regular file 'b'? rm: remove regular empty file 'c'? rm: remove symbolic link 'l'? rm: remove directory 'd'?  0
b
0
b
### end

### rm_interactive_once
mkdir d; touch a b c e d/f
rm -I a b c e </dev/null 2>&1; echo " $?"; rm -rI d </dev/null 2>&1; echo; ls
rm --interactive=once a b c </dev/null; echo y | rm -Ir d e 2>&1; echo; ls
### expect
rm: remove 4 arguments?  0
rm: remove 1 argument recursively? 
a
b
c
d
e
rm: remove 2 arguments recursively? 
### end

### rm_interactive_recursive_is_refused
### bash_diff: bashkit does not ask about each file in a directory
mkdir d; touch d/f a; yes | head -5 | rm -ri d a 2>&1; echo " $?"; ls d
### expect
rm: cannot remove 'd': -i for the contents of a directory is not supported by bashkit
rm: remove regular empty file 'a'?  1
f
### end

### mv_cp_one_file_by_two_names
# a link that takes the place of its own target would lose the file
mkdir d p; echo A > a; ln -s a l; ln -s l l2; echo D > d/f; ln -s d ld; ln -s ../d/f p/f
mv l a 2>&1; echo $?; mv l2 a 2>&1; echo $?; mv a ./a 2>&1; echo $?
mv d/f ld/f 2>&1; echo $?; mv -T ld d 2>&1; echo $?; mv p/f d 2>&1; echo $?
cp a l 2>&1; echo $?; cp l a 2>&1; echo $?; cp -f a a 2>&1; echo $?
cp -rT p d 2>/dev/null; echo $?
cat a d/f; mv l2 l; echo $?; mv a l; echo $?; cat l
### expect
mv: 'l' and 'a' are the same file
1
mv: 'l2' and 'a' are the same file
1
mv: 'a' and './a' are the same file
1
mv: 'd/f' and 'ld/f' are the same file
1
mv: 'ld' and 'd' are the same file
1
mv: 'p/f' and 'd/f' are the same file
1
cp: 'a' and 'l' are the same file
1
cp: 'l' and 'a' are the same file
1
cp: 'a' and 'a' are the same file
1
1
A
D
0
0
A
### end

### mv_cp_rm_name_with_a_slash_is_a_directory
mkdir d; echo A > a; echo B > b; ln -s d ld; echo F > d/f
mv a b/ 2>/dev/null; echo $?; cp a b/ 2>/dev/null; echo $?
mv a new/ 2>&1; echo $?; cp a new/ 2>&1; echo $?; ls -d new 2>/dev/null
rm ld/ 2>/dev/null; echo $?; rm a/ 2>&1; echo $?
cat a b d/f; readlink ld; mv d moved/; echo $?; cat moved/f
### expect
1
1
mv: cannot move 'a' to 'new/': Not a directory
1
cp: cannot create regular file 'new/': Not a directory
1
1
rm: cannot remove 'a/': Not a directory
1
A
B
F
d
0
F
### end
