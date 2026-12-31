git init -q . && git config maintenance.auto false && commit one a && commit two b && git branch side HEAD~1 && git tag v1 && git init -q --bare ../up && git remote add origin ../up && git push -q origin main main:rem main:rem2 && git fetch -q; unset HOME; ls .git/worktrees; git worktree list

git worktree add ../w1; git worktree add ../w1; git worktree add ../w2 side; git worktree add ../w3 side; git worktree add -f ../w3 side; git worktree add ../w4 main; git worktree add ../w4 v1; git worktree add ../w5 nope; git worktree add; git worktree add a b c; git worktree list; git branch

git worktree add -b nb ../w6 v1; git worktree add -b nb ../w7; git worktree add -B nb ../w7; git worktree add -B side2 ../w7 HEAD~1; git worktree add -B w1 ../w8; git worktree add -b x -B y ../w9; git worktree add --detach ../w9; git worktree add -d -b z ../w10; git worktree list

git worktree add ../rem; git -C ../rem status -sb; git worktree add --guess-remote ../rem2; git -C ../rem2 status -sb; git worktree add ../wr rem2; git -c worktree.guessRemote=true worktree add ../rem3; git worktree add --track -b tr ../wt origin/rem; git -C ../wt status -sb; git worktree add --no-track -b tr2 ../wt2 origin/rem; git -C ../wt2 status -sb; git worktree add --track ../wt3

mkdir ../full; echo x >../full/f; git worktree add ../full; mkdir ../void; git worktree add ../void; git worktree add -q ../sub/deep/w; ls ../sub/deep/w; git worktree add ../sub/w; cat ../sub/w/.git | sed 's/.*worktrees/worktrees/'; ls .git/worktrees; cat .git/worktrees/w1/commondir; cat .git/worktrees/w/HEAD

git worktree add --no-checkout ../nc; ls ../nc; git -C ../nc status -s; git worktree add --orphan ../orp; git -C ../orp status -sb; git worktree add --orphan -b oo ../orp2; git worktree add --orphan -b oo ../orp3; git worktree add --orphan ../orp4 main; git worktree add --orphan --detach ../orp4; git worktree add --orphan --no-checkout ../orp4

git worktree add --lock ../lk; git worktree add --lock --reason 'on usb' ../lk2; git worktree add --reason x ../lk3; git worktree list | grep lock; git worktree list -v | grep -A1 lk; git worktree list --porcelain | sed -n '/lk/,/^$/p'; git worktree list --porcelain -z | tr '\0' '@' | wc -l; git worktree list -z; git worktree list -v --porcelain; git worktree list x

git worktree lock ../w1; git worktree lock ../w1; git worktree lock --reason why ../w2; git worktree lock ../nope; git worktree lock .; git worktree lock; git worktree unlock ../w1; git worktree unlock ../w1; git worktree unlock .; git worktree unlock

git worktree remove ../w2; git worktree remove -f ../w2; git worktree unlock ../w2; git worktree remove ../w2; ls -d ../w2; echo d >>../w1/a; git worktree remove ../w1; git checkout -q -f --ignore-other-worktrees w1 2>/dev/null; git checkout -q main; git worktree remove -f ../w1; git branch -d w1; echo u >../w4/u; git worktree remove ../w4; rm ../w4/u; git worktree remove w4; git worktree remove .; git worktree remove ../nope; git worktree remove; git worktree remove a b; git worktree remove -f -f ../lk

git worktree move ../w6 ../m6; ls ../m6; git -C ../m6 status -sb; git worktree move ../m6 ../sub; ls ../sub; git worktree move ../sub/m6 ../w7; git worktree move ../lk2 ../lk9; git worktree move -f ../lk2 ../lk9; git worktree move -f -f ../lk2 ../lk9; git worktree move . ../x; git worktree move ../nope ../x; git worktree move ../w7; git worktree move ../w7 ../full/f; git worktree list | sed 's/ .*//'

rm -r ../w7 ../w8 ../w9; git worktree list; git worktree list -v | grep -A1 w7; git worktree list --porcelain | grep -A5 w9$; git worktree prune -n 2>&1 | sort; git worktree prune -v 2>&1 | sort; git worktree list | wc -l; git worktree prune x; rm -r ../lk9; git worktree prune -v; git worktree add ../lk9; git worktree add -f ../lk9; git worktree add -f -f ../lk9; git worktree list | grep lk9

rm -r ../rem; git worktree add ../rem; git worktree add -f ../rem; git worktree prune --expire=now -v; git worktree remove ../rem; rm -r ../rem2; git worktree remove ../rem2; git worktree prune --expire=1.year.ago -v

mv ../wt ../wtm; git worktree list | grep wt; git -C ../wtm worktree repair; git worktree list | grep wt; mv ../wtm ../wtn; git worktree repair ../wtn; git worktree list | grep wtn; echo junk >../wt2/.git; git worktree repair; git -C ../wt2 status -sb; git worktree repair ../nope; rm ../wt2/.git; git worktree repair ../wt2; git worktree repair; git -C ../wt2 status -sb

cd ../wtn; git worktree list | head -1; git rev-parse --git-dir --git-common-dir --show-toplevel --is-inside-work-tree; git rev-parse --git-path HEAD --git-path objects --git-path index; commit inwt q; git log --oneline --all | head -3; git checkout main; git checkout --ignore-other-worktrees main; git checkout -q tr; git switch main; git branch -d main; git stash list; echo w >>a; git stash; cd ../r; git stash list; git stash clear

git -C ../wtn bisect start -q HEAD HEAD~2; git worktree list | grep wtn; git checkout tr; git worktree add ../again tr; git -C ../wtn bisect reset -q; git -C ../wtn update-ref refs/worktree/foo HEAD; git for-each-ref refs/worktree; git -C ../wtn for-each-ref refs/worktree --format='%(refname)'; git rev-parse worktrees/wt/HEAD main-worktree/HEAD | wc -l; git -C ../wtn rev-parse --verify main-worktree/HEAD; git rev-parse worktrees/nope/HEAD

git config extensions.worktreeConfig true; git config --worktree x.y main; git -C ../wtn config --worktree x.y other; git config x.y; git -C ../wtn config x.y; ls .git/config.worktree; git worktree nope; git worktree; git config worktree.useRelativePaths true; git worktree add -q --detach ../rel; cat ../rel/.git; cat .git/worktrees/rel/gitdir; git -C ../rel status -sb; git config extensions.relativeWorktrees

git init --bare ../b1; git init --bare ../b1; git init --separate-git-dir ../sep ../s1; cat ../s1/.git | wc -l; git -C ../s1 status -sb; git init --separate-git-dir ../sep2 ../s1; ls ../sep; ls -d ../sep2; git init --separate-git-dir ../q --bare ../q1; git init -b trunk ../i1; git -C ../i1 symbolic-ref HEAD; git init -b other ../i1; git init -b 'a..b' ../i2; git -c init.defaultBranch=dflt init ../i3; git -C ../i3 symbolic-ref HEAD; git init -q --object-format=nope ../i4; git init --ref-format=nope ../i4; git init --ref-format=files ../i4; git init a b

mkdir -p ../tpl/hooks ../tpl/info; echo hk >../tpl/hooks/x; echo '*.t' >../tpl/info/exclude; ln -s x ../tpl/hooks/y; git init --template ../tpl ../t1; find ../t1/.git/hooks ../t1/.git/info | sort; git init --template= ../t2; ls ../t2/.git; git init --template=../notpl ../t3; (unset GIT_TEMPLATE_DIR; git -c init.templateDir=../tpl init -q ../t4); ls ../t4/.git/hooks; GIT_TEMPLATE_DIR=../tpl git init -q ../t5; ls ../t5/.git/hooks; for m in group all umask 0640 world true false 0640x; do git init --shared=$m ../sh-$m; git -C ../sh-$m config core.sharedRepository; done; git init --shared ../shx; git -C ../shx config core.sharedRepository

GIT_DIR=../gd git init; ls ../gd/HEAD; GIT_DIR=../gd2 GIT_WORK_TREE=../gw git init; git --git-dir=../gd2 config core.worktree | wc -l; GIT_WORK_TREE=../gw git init ../gg; git --git-dir=../gd3 --work-tree=. init; git --bare init ../bb; git -C ../bb config core.bare; mkdir ../in; cd ../in; git --bare init; ls -d HEAD objects refs; cd ../r

B=$(git rev-parse HEAD); git update-index --add --cacheinfo 160000,$B,sm; git rm -q --cached sm; git submodule; git submodule status; git submodule summary
