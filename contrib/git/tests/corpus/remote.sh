# Remotes: their configuration, what they have, and what they lose.
git init -q ../up; cd ../up; commit one a; commit two a; git branch topic; git checkout -q -b fix/deep; commit three b; git tag -a -m 'version 1' v1.0; git tag light HEAD~1; git checkout -q main

cd ../r; git init -q

git remote; git remote -v

git remote add origin ../up; git remote; git remote -v; cat .git/config

git remote add origin other

git remote add -f second ../up

git remote add 'bad name' x; git remote add origin/sub x; git remote add sec x; git remote add '' x

git remote add -t main -t topic -m main --no-tags third ../r/../up; cat .git/config; git symbolic-ref refs/remotes/third/HEAD

git remote add --mirror=fetch mir ../up; git remote add --mirror=push out ../up; git remote add --mirror old ../up; git remote add --mirror=both x ../up

git remote -v

git fetch

git fetch third; git branch -a -vv

git remote show origin

git remote show -n origin; git remote show -n out; git remote show -n third

git checkout topic; git checkout -b mine origin/main; git checkout -q mine; git config branch.mine.remote origin; git config branch.mine.merge refs/heads/main; git checkout -q --no-track -b topic origin/main; git config branch.topic.rebase true; git config branch.mine.pushRemote third; git remote show origin

cd ../up; git branch -D topic; git branch extra; git checkout -q -b master; git branch -D main; cd ../r; git remote show origin

git remote prune -n origin

git remote prune origin; git remote prune origin

git remote set-head origin -a

git remote set-head origin main; git remote set-head origin nope; git remote set-head origin extra; git remote set-head origin -a

git fetch origin; git remote set-head origin -a; git remote set-head origin -a; git symbolic-ref refs/remotes/origin/HEAD

git remote set-head origin -d; git symbolic-ref refs/remotes/origin/HEAD

git remote rename second renamed; git remote -v; git config --get-regexp 'remote.renamed'; git for-each-ref refs/remotes/renamed refs/remotes/second

cat .git/logs/refs/remotes/renamed/extra | cut -d' ' -f1-4,7-

git remote rename nope x; git remote rename origin renamed; git remote rename origin 'a b'; git remote rename mir mirror2

git config remote.pushDefault origin; git remote rename origin upstream; cat .git/config

git symbolic-ref refs/remotes/upstream/HEAD refs/remotes/upstream/extra; git remote rename upstream origin; git symbolic-ref refs/remotes/origin/HEAD

git remote rm nope; git remote get-url nope; git remote set-url nope x; git remote set-branches nope x

git remote get-url origin; git remote get-url --push --all out; git remote set-url --add origin more; git remote set-url --push origin ssh://git@example.com/x.git; git remote -v

git remote get-url --all origin; git remote get-url --push origin

git remote set-url origin new; git remote set-url origin new mor; git remote set-url origin new2 zzz; git remote set-url --delete origin 'up|new'; git remote set-url --delete origin new; git remote get-url --all origin

git remote set-url --delete --push origin example; git remote set-url --add --delete origin x

git remote set-url origin ../up; git remote -v

git remote set-branches origin main topic; git remote set-branches --add origin 'fix/*'; git config --get-all remote.origin.fetch

git remote set-branches origin '*'; git config --get-all remote.origin.fetch

git config url.../up.insteadOf short:; git remote add ins short:; git remote -v | grep ins; git ls-remote short: HEAD; git config url.pushy.pushInsteadOf ../up; git remote -v | grep ins

git ls-remote ../up

git ls-remote --tags ../up; git ls-remote --branches ../up; git ls-remote --refs ../up; git ls-remote -h -t ../up

git ls-remote ../up master; git ls-remote ../up 'v*'; git ls-remote --exit-code ../up nope; git ls-remote --symref ../up HEAD

git ls-remote --sort=-refname ../up; git ls-remote --sort=v:refname --tags ../up; git ls-remote --get-url origin

git ls-remote; git ls-remote -q origin extra; git ls-remote nowhere; git ls-remote ''

git config remotes.few 'origin renamed'; git remote update few; git remote update; git remote -v update -p origin

git remote rm mirror2; git remote remove origin; git remote; git for-each-ref refs/remotes; cat .git/config

git remote rm out; git remote rm old; git remote rm third; git remote rm renamed; git remote rm ins; git remote
