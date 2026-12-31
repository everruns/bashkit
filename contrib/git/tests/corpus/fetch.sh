# fetch and pull, from repositories next to ours.
git init -q ../up; cd ../up; commit one a; commit two a; git branch topic; git tag -a -m 'version 1' v1.0; cd ../r

git init -q; git fetch; git fetch origin; git pull

git remote add origin ../up; git fetch; git status; cat .git/FETCH_HEAD

git fetch; git fetch -v; git fetch -q

git merge origin/main; git branch -u origin/main

cd ../up; commit three a; git tag light; git checkout -q -b new/one; commit four b; git checkout -q main; cd ../r

git fetch --dry-run 2>&1 | uniq; git rev-parse origin/main

git fetch; cat .git/FETCH_HEAD; git status -sb

git pull; git log --oneline -3; git reflog -2

git pull

cd ../up; git checkout -q topic; git commit -q --amend -m 'two again'; git checkout -q main; commit five a; git tag -f light; cd ../r; git fetch --tags

git fetch --force --tags; git fetch origin main:refs/heads/copy topic:topic2 v1.0

git branch -a; cat .git/FETCH_HEAD

git fetch origin nope; git fetch origin main:main; git fetch ../nowhere; git fetch origin topic:copy; git fetch origin +topic:copy

git fetch ../up main; git log -1 --format=%s FETCH_HEAD; git fetch ../up; cat .git/FETCH_HEAD

git fetch --porcelain; git fetch --porcelain origin main:c2 +topic:c2

git config fetch.output compact; git fetch origin main:refs/remotes/origin/zz topic:t3; git config --unset fetch.output

cd ../up; git branch -D new/one; git branch new; cd ../r; git fetch

git fetch --prune --dry-run; git fetch --prune

cd ../up; git branch -m new gone; cd ../r; git config fetch.prune true; git fetch; git config --unset fetch.prune

git fetch --prune origin '+refs/heads/t*:refs/remotes/origin/t*'; git for-each-ref refs/remotes

git fetch --append origin topic; cat .git/FETCH_HEAD; git fetch --no-tags -v origin

git config remotes.all2 'origin origin'; git fetch --multiple origin; git fetch all2; git fetch --all; git fetch --all origin; git fetch nothing-here --multiple

commit local c; git pull; git status -sb

git pull --ff-only; git pull --no-rebase; git log --oneline --graph -4; git log -1 --format=%B

git reset -q --hard HEAD~1; git pull --rebase; git log --oneline -3; git reflog -4

cd ../up; commit six a; git checkout -q topic; commit side d; git checkout -q main; cd ../r; git pull origin main topic; git log -1 --format='%s%n%P'; git log --oneline --graph -6

echo dirty >> a; cd ../up; commit seven a; cd ../r; git pull --no-rebase; git pull --rebase; git checkout a

commit clash a; git pull --no-rebase; git status; git merge --abort

git config pull.rebase true; git pull; git status; git rebase --abort; git config --unset pull.rebase

git pull --rebase --autostash -X theirs; git log --oneline -2

git checkout -q -b lonely; git pull; git pull origin; git pull origin nope

git checkout -q --detach; git pull; git checkout -q main

git fetch --set-upstream origin topic; git config --get-regexp 'branch.main'; git fetch -u origin main:main; git fetch origin --depth 0; git fetch --unshallow

git fetch origin HEAD; git fetch origin 'refs/tags/*:refs/tags/x/*'; git tag

git fetch origin refs/heads/main:refs/heads/side/x refs/heads/topic:refs/heads/side/x; git fetch origin ':'; git fetch origin a..b

git fetch origin tag v1.0; git fetch origin tag; cat .git/FETCH_HEAD

git config --add remote.origin.fetch '^refs/heads/topic'; git update-ref -d refs/remotes/origin/topic; git fetch; git branch -r

git fetch origin $(git -C ../up rev-parse main~1); cat .git/FETCH_HEAD; git fetch origin 1234567890123456789012345678901234567890 2>&1 | sort

git init -q ../s; cd ../s; git fetch --depth 2 ../up main; git log --oneline FETCH_HEAD; cat .git/shallow; git fetch --depth 1 ../up main; cat .git/shallow; cd ../r

cd ../s; git remote add origin ../up; git fetch --deepen 1 origin; git log --oneline origin/main; git fetch --unshallow; ls .git/shallow; git log --oneline origin/main | wc -l; git fsck; cd ../r
