git init -q; commit base a; commit b1 b; git checkout -q -b topic; commit t1 t; commit t2 u; commit t3 a changed; git checkout -q main; commit m1 m; git log --graph --all --oneline

git checkout topic; git rebase main; git log --graph --oneline

git rebase main

git checkout main; commit m2 a mainside; git checkout -q topic; git rebase main

git status

cat a

git rebase --continue

echo resolved > a; git add a; git rebase --continue; git log --oneline

git cherry-pick main~1; git status -s

git cherry-pick --abort

git revert HEAD --no-edit; git log -2

git rebase -i --autosquash main

git commit --allow-empty -qm 'fixup! t1'; GIT_SEQUENCE_EDITOR=cat git rebase -i --autosquash main; git log --oneline

git rebase --onto main~1 main topic; git log --oneline --graph --all

git rebase --abort
