git init -q . && git config maintenance.auto false && commit one a "$(seq 1 9)" && commit two b && git tag t1 && commit three a "$(seq 0 9)" && git init -q --bare ../up && git remote add origin ../up && git push -q origin main

git branch

git branch new

git branch new

git branch -f new HEAD~1

git branch -v

git branch -vv

git branch -a

git branch -r

git branch --list 'n*'

git branch nope..x

git branch x nope

git branch -d new

git branch new HEAD~1

git branch -m new newer

git branch -m nope x

git branch -M newer main

git branch -c newer copy

git branch -c newer copy

git branch -C newer copy

git branch -D nope

git branch -d copy newer

git branch -d main

git branch -m main

git branch -m trunk

git branch --show-current

git branch -m main

git branch --contains HEAD~1

git branch --no-contains t1

git branch --merged

git branch --no-merged

git branch --points-at HEAD

git branch --format='%(refname:short)%(HEAD)'

git branch --sort=-committerdate

git branch --column

git branch -q -d x

git branch --abbrev=4 -v

git branch --no-abbrev -v

git branch -i --list 'M*'

git branch --color=always | cat -v

git branch tr origin/main

git branch -vv

git branch -t tr2 main

git branch --no-track tr3 origin/main

git branch -u origin/main

git branch -vv | cut -c1-60

git branch --set-upstream-to=nope

git branch --set-upstream-to=origin/main tr3

git branch --unset-upstream tr3

git branch --unset-upstream tr3

git status -sb

commit four c; git status -sb

git status | head -4

git branch -v

git for-each-ref --format='%(upstream:track)' refs/heads/main

git reset -q --hard HEAD~2; git status | head -4

git checkout -q -; git branch --edit-description

EDITOR='sh -c "echo about >\$1" x' git branch --edit-description

git config branch.main.description

git branch -D tr tr2 tr3

git reset -q --hard origin/main; git checkout

git checkout -b s1

git checkout main

git checkout -b s1

git checkout -B s1 HEAD~1

git checkout -

git checkout nope

git checkout t1

git status | head -2

git branch

git checkout -q main; git checkout --detach

git checkout -q main; git checkout HEAD~1 -- a

git status --short

git checkout HEAD -- .

echo x >>a; git checkout a

git checkout -- a

git checkout s1

echo x >>a; git checkout main

git checkout -f main

git checkout -q s1; echo x >>a; git checkout -m main

git status --short

git diff

git reset -q --hard; git checkout --orphan orp

git status --short

git commit -qm orp; git log --oneline

git checkout -q main; git branch -D orp

git checkout -t origin/main

git checkout -b tt -t origin/main

git checkout -q --no-track -b tu origin/main; git checkout -q main; git push -q origin s1:rem

git fetch -q

git branch -r

git checkout rem

git checkout --no-guess rem2

git checkout main

git checkout --nope

git checkout -b

git checkout -b a..b

git checkout -l -q -b logged

git checkout -q main; git checkout --ignore-other-worktrees main

git checkout main a nope

git checkout -p </dev/null

git checkout --overwrite-ignore -q s1

git checkout -q main; git checkout HEAD~1 HEAD

git checkout --pathspec-from-file=nope

git switch s1

git switch -

git switch nope

git switch -c s2

git switch -c s2

git switch -C s2 HEAD~1

git switch HEAD~1

git switch --detach HEAD~1

git switch -d main

git switch main

git switch --orphan orp2

ls

git switch -f main

git switch t1

git switch

git switch -c x nope

git switch --guess rem

git switch --discard-changes main

echo u >c2; git switch -q s1

git switch -q main

git switch a

git switch -c tt2 --track origin/main

git switch main

git merge --no-commit --no-ff s2

git switch s1

git switch -c dirty

git merge --abort

git switch -q main

git checkout -q -b m1 HEAD~1; echo m1 >m1; git add m1; tick; git commit -qm m1; git checkout -q main; tick; git merge m1; git log --oneline --graph -3

git merge m1

git reset -q --hard HEAD^; tick; git merge --no-edit -m named m1; git log -1 --format=%B

git reset -q --hard HEAD^; git merge --ff-only m1

git merge --squash m1

git status --short

git commit -qm sq; git merge --no-ff --no-commit m1

git merge --continue

git log -1 --format=%s

git merge --log m1

git merge nope

git merge --abort

git merge --continue

git merge

git merge -s nope m1

git merge -s ours --no-edit s1 -m ours

git diff HEAD^1 --stat

git merge --stat --no-ff --no-edit t1

git merge --into-name=other --no-edit s2

git merge --quit

git merge --ff-only --no-ff m1

git merge -m x -F y m1

git checkout -q -b c1 t1; echo one1 >f; echo k >k; git add .; tick; git commit -qm c1; git checkout -q -b c2 t1; echo two2 >f; echo k >k; git add .; tick; git commit -qm c2; tick; git merge c1; cat f

git status

git merge c1

git commit -m x

git merge --abort

git status --short

git merge -X ours -q c1 -m xo

cat f

git reset -q --hard HEAD^; git merge -X theirs --no-edit c1

cat f

git reset -q --hard HEAD^; git -c merge.conflictStyle=diff3 merge -q c1

cat f

git merge --abort

git -c merge.conflictStyle=zdiff3 merge c1 >/dev/null

cat f

git rerere 2>/dev/null

echo fixed >f; git add f; git merge --continue

git log -1 --format=%B

git reset -q --hard HEAD^; git merge -X nope c1

git merge --no-verify --signoff --no-edit -X ours c1

git log -1 --format=%B

git merge --allow-unrelated-histories --autostash m1 --no-edit

git checkout -q -b d1 t1; git mv a A2

git rm -q b

tick; git commit -qm mv; git checkout -q -b d2 t1; sed -i 's/^5$/five/' a; echo bb >>b; tick; git commit -qam mod; tick; git merge d1; git status --short

git ls-files -s

ls

git diff

git rm -q b

tick; git commit -qm 'keep d1'; git show --stat --format=%s

git checkout -q -b e1 t1; mkdir dd; echo 1 >dd/f; git add .; tick; git commit -qm dir; git checkout -q -b e2 t1; echo 2 >dd; git add .; tick; git commit -qm file; git merge e1

git status --short

git merge --abort

git checkout -q -b g1 t1; tick; git commit -q --allow-empty -m g1; git checkout -q -b g2 t1; echo g2 >g2; git add .; tick; git commit -qm g2; git checkout -q main; tick; git merge --no-edit g1 g2; git log -1 --format='%s %p' | wc -w

git merge -s octopus --no-edit c1 c2

git status --short

git reset -q --hard main; git checkout -q main; git cherry-pick c1

git status --short | head -2

git cherry-pick --abort

git cherry-pick -x m1

git log -1 --format=%B

git cherry-pick m1

git cherry-pick --skip

git cherry-pick --allow-empty m1 -q

git cherry-pick --empty=drop m1

git cherry-pick -n s2

git status --short

git reset -q --hard; git cherry-pick -s g2

git log -1 --format=%B

git cherry-pick nope

git cherry-pick t1..c2

cat f

echo r >f; git add f; git cherry-pick --continue --no-edit

git log --oneline -1

git cherry-pick --continue

git cherry-pick --abort

git cherry-pick --quit

git cherry-pick -m 1 HEAD

git cherry-pick -e --keep-redundant-commits g1 -q

git cherry-pick

git cherry-pick c1

git cherry-pick --quit

git reset -q --hard; git revert --no-edit HEAD

git log -1 --format=%B

git revert --no-edit HEAD

git log -1 --format=%s

git revert -n HEAD

git status

git revert --abort

git status -s

git revert nope

git revert --no-edit HEAD~1..HEAD

git revert --no-edit --reference HEAD

git log -1 --format=%B

git revert -s --no-edit HEAD

git log -1 --format=%B

echo zz >>f; git commit -qam zz; echo yy >f; git commit -qam yy; git revert --no-edit HEAD~1

git status --short

git revert --skip

git revert --continue

git log --merges --format=%h -1 | wc -l
