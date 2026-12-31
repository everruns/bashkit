git init -q . && git config maintenance.auto false && seq 1 40 >a && printf 'x\n' >b && printf 'gone\n' >c && printf '#!/bin/sh\n' >m && printf 'a\0b' >bin && git add . && git commit -qm one; change() { sed -i 's/^3$/three/;s/^5$/five/;s/^7$/seven/;s/^20$/twenty/;s/^38$/last/' a; }; unset HOME

git add -p; echo "$?"; change; git add -p </dev/null; echo "$?"; git status -s

printf 'y\nn\ny\n' | git add -p; git diff --cached --stat; git diff | grep '^[-+]'; git reset -q; printf 'n\ny\nn\n' | git add -p a; git diff --cached | grep '^[-+@]'; git reset -q --hard

change; printf 's\ny\nn\ny\nq\n' | git add -p; git diff --cached; git diff; git reset -q; printf 's\nn\ny\nn\nn\ny\n' | git add -p; git diff --cached; printf 'a\n' | git add -p; git diff --cached --stat; git reset -q

printf 'd\n' | git add -p; printf 'q\n' | git add -p; printf '?\nq\n' | git add -p; printf 'x\nyes\n\nz\ns\ns\n?\nn\n' | git add -p; git status -s

printf 'J\nJ\nJ\nK\nK\nj\nk\nn\nk\ny\nj\np\nP\nn\n' | git add -p; git diff --cached --stat; git reset -q; printf 'g2\ng\n1\ng\n\n3\ng 9\ngx\n/last\n/nothing\n/\ntwenty\n/(\nq\n' | git add -p 2>&1 | sed 's/Malformed.*/Malformed/'; printf 'y\nK\nn\n?\nq\n' | git add -p; git diff --cached --stat; git reset -q

GIT_EDITOR="sed -i 's/^+three/+THREE/'" ; export GIT_EDITOR; printf 'e\nn\nn\n' | git add -p; git diff --cached | grep '^[-+]'; git reset -q; GIT_EDITOR="sed -i /^+five/d" ; printf 'e\nn\nn\n' | git add -p; git diff --cached; git reset -q; GIT_EDITOR="sed -i d"; printf 'e\nn\nn\nn\n' | git add -p; GIT_EDITOR="sed -i 's/^ 4/ 44/'"; printf 'e\nmaybe\nn\nn\nn\nn\n' | git add -p; git status -s; GIT_EDITOR=cat; printf 's\ne\nn\ne\nn\nn\n' | git add -p | grep '^#'; git diff --cached --stat; unset GIT_EDITOR; git reset -q --hard

rm c; chmod +x m; echo y >>m; echo z >>b; printf 'c\0d' >bin; printf 'y\nn\ny\ny\ny\n' | git add -p; git status -s; git diff --cached | cat; git reset -q; printf 'n\ny\nn\nn\n?\nq\n' | git add -p c m; git status -s; printf 'y\n' | git add -p bin; git reset -q --hard

echo new >n; : >empty; git add -N n empty; printf 'y\ny\n' | git add -p; git status -s; git reset -q; rm n empty; printf 'no newline' >b; printf 'y\n' | git add -p; git diff --cached; git reset -q --hard

change; git add a; printf 's\ny\nn\nn\ny\nn\n' | git reset -p; git diff --cached; git diff; printf 'y\ny\ny\n' | git reset -p HEAD; git status -s; git add a; printf '?\nq\n' | git reset -p; git commit -qm two; printf 'y\nn\nn\n' | git reset -p HEAD~1; git status -s; git diff --cached; printf '?\nq\n' | git reset -p HEAD~1; git reset -q --hard; echo i >i; git add i; printf 'y\n' | git reset -p; git status -s; rm -f i

git reset -q --hard HEAD~1; change; printf 'y\nn\n?\ny\n' | git checkout -p; git diff | grep '^[-+@]'; git add a; sed -i 's/^10$/ten/' a; printf 'y\ny\ny\n' | git checkout -p HEAD; git status -s; git reset -q --hard; change; printf 's\nn\ny\nn\nn\n?\nq\n' | git checkout -p HEAD a; git status -s; git diff | grep '^[-+@]'; git reset -q --hard

change; git commit -qam two; printf 'y\nn\n?\nn\n' | git checkout -p HEAD~1; git status -s; git diff HEAD | grep '^[-+@]'; git reset -q --hard; printf 'y\nn\nn\n' | git restore -p --source=HEAD~1; git status -s; git reset -q --hard; printf 'y\nn\nn\n' | git restore -p --source=HEAD~1 --staged; git status -s; git reset -q --hard; sed -i 1d a; printf 'y\n' | git restore -p; git status -s; sed -i 1d a; printf 'y\n' | git restore -p -s HEAD a; git status -s; sed -i 1d a; git add a; printf 'y\n' | git restore -p --staged a; git status -s; git restore -p --staged --worktree a </dev/null; git reset -q --hard

git reset -q --hard HEAD~1; change; printf 'y\nn\nn\n' | git commit -p -m part; git show --stat --format=%s; git status -s; printf 'n\nn\n' | git commit -p -m none; printf 'y\nn\n' | git commit -q -p --amend --no-edit; git show --format=%s; printf 'y\n' | git stash -p; git stash show -p; git status -s; git stash drop -q; git reset -q --hard; seq 1 40 >a; echo z >>b; printf 'n\nn\nn\ny\n' | git stash push -p -m only; git status -s; git stash show -p; git reset -q --hard

change; printf 'q\n' | git add -p -U0; printf 'q\n' | git add -p -U1 --inter-hunk-context=20; git -c diff.context=1 add -p </dev/null; git add -U1; git commit -U1 -m x; git reset -U1; git add -p -U-1; git add -p nope; git reset -p --hard; git reset --mixed -p; git checkout -p nope; git -c diff.noprefix=true add -p </dev/null; sed -i 's/$/\r/' b; printf 'y\n' | git add -p b; git status -s; git reset -q --hard

git checkout -q -b other; sed -i 's/^20$/SIDE/' a; git commit -qam side; git checkout -q -; sed -i 's/^20$/MAIN/' a; git commit -qam mainly; git merge other; printf 'y\n' | git add -p; git status -s; git reset -q --hard; ln -s a l; git add l; git commit -qm l; rm l; echo f >l; printf 'y\ny\n' | git add -p; git status -s; git log -1 --format=%T
