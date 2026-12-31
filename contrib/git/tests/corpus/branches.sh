git init -q; commit one a; commit two b; git branch topic; git branch

git checkout topic; commit three c; commit four a other; git log --oneline

git checkout main; commit five d; git branch -vv

git merge topic

git log --graph --oneline --decorate

git branch -d topic; git branch -D main

git checkout -b conflict HEAD~1; commit six a mine; git merge main

git status

git diff

cat a

git add a; git commit -m merged; git log --graph --format='%h %s %p'

git reset --hard HEAD~1; git status

git tag v1; git tag -a v2 -m 'Tag two'; git tag -n; git show v2; git describe

git switch -c new v1; git switch -; git checkout v1; git status

git checkout nothing

git switch main; git reset --soft HEAD^; git status -sb

git stash; git stash list; git stash show -p; git stash pop

git reset HEAD; git reset --hard ORIG_HEAD
