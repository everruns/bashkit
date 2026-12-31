git init -q . && commit one a "$(seq 1 9)" && commit two b && echo '*.o' >.gitignore && git add .gitignore && tick && git commit -qm ignore

git stash

git stash list

git stash pop

git stash show

git stash drop

git stash clear

git stash branch x

git stash apply 'stash@{3}'

git stash nope

sed -i s/5/five/ a; echo x >>b; git add b; tick; git stash; git status --short

git stash list

git stash show

git stash show -p

git stash show --stat --patch

git stash show --name-only

git stash show stash@{0}

git log --graph --format=%s stash@{0}

git stash pop

git status --short

git stash push -q -m 'with a name' && git stash list

git stash apply --index

git status --short

git stash drop

git stash list

tick; git stash push --keep-index; git status --short

git stash pop

git reset -q --hard; echo u >u; echo o >t.o; sed -i s/1/uno/ a; tick; git stash -u; ls

git stash show --include-untracked

git stash show --only-untracked

git stash show -u -p

git stash pop

tick; git stash push -a; ls

git stash pop -q

ls

rm t.o; echo q >>b; git add b; tick; git stash push --staged -m st; git status --short

git stash pop --index

git status --short

tick; git stash push -m 'only b' -- b; git status --short

git stash pop

tick; git stash push nope; git stash push -u -- u

ls

git stash pop -q

git stash save 'old style'

git stash save -u

git stash list

git stash list --format=%gs

git stash clear

git stash list

git reset -q --hard; rm -f u; echo mine >b; tick; git stash -q; echo theirs >b; git commit -qam theirs; git stash pop

git status --short

cat b

git stash list

git checkout -q --theirs b; git add b; git stash drop -q

git reset -q --hard; echo dirty >>a; tick; git stash -q; echo other >>a; git stash apply

git status --short

git reset -q --hard; tick; git stash branch fromstash; git status --short

git branch

git stash list

git commit -qam done; git checkout -q main; echo z >>a; s=$(git stash create msg); git cat-file -p "$s" | sed 1,3d

git stash store -m stored "$s"

git stash list

git stash store nope

git reset -q --hard; git stash apply "$s"

git stash list

git stash apply 0

git reset -q --hard; for i in 1 2; do echo $i >>a; tick; git stash push -qm "n$i"; done

git stash list

git stash drop 1

git stash list

git stash pop stash@{5}

git rev-parse stash@{0} >/dev/null

git stash show 1 --name-only

git reflog show stash

git stash export --print 2>/dev/null | wc -l

git reset -q --hard; rm a; tick; git stash; ls

git stash pop

ls

git reset -q --hard; git rm -q b

tick; git stash push -m rmd; git stash pop --index

git status --short

git reset -q --hard; mkdir d; echo n >d/n; git add d; tick; git stash; ls

git stash pop

git status --short

git reset -q --hard; git stash push -p

git stash push --nope

git stash push -k -u -q

git stash list

git stash show -p stash@{0} --stat

cd d 2>/dev/null; git stash list | wc -l
