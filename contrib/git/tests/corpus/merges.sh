git init -q . && git config maintenance.auto false && mkdir -p lib/x && seq 1 30 >a && seq 101 130 >lib/one && seq 201 230 >lib/two && seq 301 330 >lib/x/three && printf 'p\0q' >bin && echo s >s && git add -A && git commit -qm base && git tag base; at() { git checkout -qB "$1" "$2"; }; done_() { git add -A; tick; git commit -qm "$1"; }; try() { git checkout -qB t "$1" && tick && git merge --no-edit "${@:2}"; echo "= $?"; git status -s; git ls-files -s | cut -c1-14,48-; git reset -q --hard; git clean -qfd; }

at l base; git mv lib/one lib/uno; sed -i 's/^105$/l/' lib/uno; done_ l; at r base; sed -i 's/^120$/r/' lib/one; done_ r; try l r; try r l

at r2 base; git mv lib/one lib/eins; done_ r2; try l r2; try r2 l

at r3 base; git mv lib/one lib/uno; sed -i 's/^105$/zz/' lib/uno; done_ r3; try l r3; git checkout -q t; git merge -q l r3; git reset -q --hard

at r4 base; git rm -q lib/one; done_ r4; try l r4; try r4 l

at r5 base; git rm -q lib/one; echo new >lib/uno; done_ r5; try l r5; try r5 l

at l6 base; git mv lib/one same; done_ l6; at r6 base; git mv lib/two same; done_ r6; try l6 r6

at dl base; git mv lib new; done_ dl; at dr base; echo n >lib/added; echo m >lib/x/added; git mv s lib/s; done_ dr; try dl dr; try dr dl

git config merge.directoryRenames true; try dl dr; try dr dl; git config merge.directoryRenames false; try dl dr; git config --unset merge.directoryRenames

at ds base; mkdir n1 n2; git mv lib/one n1; git mv lib/two n2; git mv lib/x/three n1; done_ ds; try ds dr

at dm base; mkdir -p new; git mv lib/one lib/two new; done_ dm; try dm dr

at tl base; rm a; ln -s s a; done_ tl; at tr base; sed -i 's/^5$/five/' a; done_ tr; try tl tr; try tr tl

at sl base; rm s; ln -s one s; done_ sl; at sr base; rm s; ln -s two s; done_ sr; try sl sr; try sl sr -Xours; try sl sr -Xtheirs

at bl base; printf 'p\0l' >bin; done_ bl; at br base; printf 'p\0r' >bin; done_ br; try bl br; try bl br -Xours; try bl br -Xtheirs; git show bl:bin | od -c | head -1

at ml base; chmod +x a; done_ ml; at mr base; sed -i 's/^5$/five/' a; done_ mr; try ml mr; at mm base; rm s; echo s2 >s; chmod +x s; done_ mm; at mn base; echo s3 >s; done_ mn; try mm mn

at fl base; rm s; mkdir s; echo f >s/f; done_ fl; at fr base; echo s9 >s; done_ fr; try fl fr; try fr fl

at al base; seq 1 10 >both; done_ al; at ar base; seq 1 9 >both; chmod +x both; done_ ar; try al ar

at c1 base; sed -i 's/^10$/ten/' a; done_ c1; at c2 base; sed -i 's/^20$/twenty/' a; done_ c2; git checkout -q c1; git merge -q --no-edit c2; git checkout -q c2; git merge -q --no-edit c1~1; sed -i 's/^ten$/TEN/' a; done_ c2b; git checkout -q c1; sed -i 's/^twenty$/TWENTY/' a; done_ c1b; git merge-base --all c1 c2 | wc -l; try c1 c2

git checkout -q c1; sed -i 's/^ten$/tenner/' a; done_ c1c; try c1 c2; git checkout -qB t c1; git -c merge.conflictStyle=diff3 merge c2; cat a | sed -n 8,20p; git reset -q --hard; git -c merge.conflictStyle=zdiff3 merge c2; sed -n 8,20p a; git reset -q --hard; git -c merge.conflictStyle=nope merge c2

at x1 base; sed -i 's/^10$/A/' a; done_ x1; at x2 base; sed -i 's/^10$/B/' a; done_ x2; git checkout -q x1; git merge -q x2; echo M1 >mm; git checkout --ours a; done_ m1; git checkout -q x2; git merge -q x1~1; git checkout --ours a; done_ m2; git merge-base --all x1 x2 | wc -l; try x1 x2; git checkout -qB t x1; git -c merge.conflictStyle=diff3 merge x2; sed -n 5,30p a; git reset -q --hard

at wl base; sed 's/$/  /' a >t; mv t a; done_ wl; at wr base; sed -i 's/^5$/five/' a; done_ wr; try wl wr -Xignore-space-at-eol; try wl wr -Xignore-space-change; try wl wr -Xignore-all-space; try wl wr -Xignore-cr-at-eol | tail -3

try l r -Xno-renames; try l r -Xfind-renames; try l r -Xfind-renames=90%; try l r -Xrename-threshold=99; try l r -Xpatience; try l r -Xdiff-algorithm=histogram; try l r -Xdiff-algorithm=nope; try l r -Xnope; try l r -Xrenormalize -Xno-renormalize

git config merge.renames false; try l r; git config merge.renames copies; try l r; git config --unset merge.renames; git config diff.renames false; try l r; git config --unset diff.renames; git config merge.renameLimit 1; try l r; git config --unset merge.renameLimit

at ul base; sed -i 's/^10$/L/' a; echo 'a merge=union' >.gitattributes; done_ ul; at ur base; sed -i 's/^10$/R/' a; done_ ur; try ul ur; git show t:a | sed -n 9,12p; git checkout -q ul; echo 'a merge=binary' >.gitattributes; done_ ub; try ul ur; git checkout -q ul; echo 'a -merge' >.gitattributes; done_ un; try ul ur; git checkout -q ul; echo 'a conflict-marker-size=10' >.gitattributes; done_ us; git checkout -qB t ul; git merge ur; sed -n 9,16p a; git reset -q --hard; git checkout -q ul; echo 'a merge=text' >.gitattributes; done_ ut; try ul ur

L=$(git rev-parse c1) R=$(git rev-parse c2); at gl base; git update-index --add --cacheinfo 160000,$L,sub; git commit -qm gl; at gr base; git update-index --add --cacheinfo 160000,$R,sub; git commit -qm gr; git checkout -qB t gl; git merge gr; git ls-files -s sub; git reset -q --hard

git checkout -qB t l; git merge -s ours --no-edit r; git log -1 --format=%s; git reset -q --hard HEAD~1; git merge -s resolve --no-edit c1; git reset -q --hard l; git merge -s recursive --no-edit c1; git reset -q --hard l; git merge -s nope c1; git merge -s octopus --no-edit c1; git reset -q --hard; git checkout -q base; git merge --no-edit c1 tr; git log -1 --format=%p | wc -w; git status -s

git checkout -qB t l; git merge --no-edit c1 tr mr; git log -1 --format='%s|%p' | wc -w; git reset -q --hard l; git merge c1 x1; git status -s; git reset -q --hard; git merge --squash c1 tr; git status -s; git reset -q --hard

git merge-tree --quiet l r; echo $?; git merge-tree --quiet l r3; echo $?; git merge-tree --write-tree l r; git merge-tree --write-tree l r3; git merge-tree --write-tree --name-only l r3; git merge-tree --write-tree --no-messages -z l r3 | tr '\0' '@'; echo; git merge-tree --write-tree --merge-base=base l c1; git merge-tree --messages l c1; git merge-tree --quiet -z l r; git merge-tree nope l; git merge-tree l; git merge-tree --name-only dl dr; git merge-tree x1 x2; git merge-tree --allow-unrelated-histories l r; printf 'l r\nl r3\n' | git merge-tree --stdin | tr '\0' '@'

git merge-file; seq 1 9 >m1; seq 1 9 >m2; seq 1 9 >m3; sed -i 's/3/x/' m1; sed -i 's/7/y/' m3; git merge-file -p m1 m2 m3; sed -i 's/3/z/' m3; git merge-file -p m1 m2 m3; echo $?; git merge-file -p --diff3 -L A -L B -L C m1 m2 m3; for o in ours theirs union zdiff3 marker-size=3 'diff-algorithm=patience'; do git merge-file -p --$o m1 m2 m3; done; git merge-file -q m1 m2 m3; cat m1; git merge-file -p bin m2 m3; git merge-file -p nope m2 m3; git merge-file --object-id -p base:a l:a x1:a | head -12
