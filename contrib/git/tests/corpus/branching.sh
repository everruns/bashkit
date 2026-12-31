git init -q --bare ../up; git init -q . && git config maintenance.auto false && commit one a && commit two b && git remote add origin ../up && git push -q origin main main:side main:topic/x && git fetch -q && git branch wip HEAD~1 && git tag v1

git branch -f main; git branch -f 'bad..name'; git branch ok nope; git branch ''; git branch HEAD; git branch -f main HEAD~1

git branch --track t1 origin/side; git config --get-regexp '^branch.t1'; git branch --track=inherit t2 t1; git config --get-regexp '^branch.t2'; git branch --track=direct t3 main; git config --get-regexp '^branch.t3'; git branch --track t4 v1; git branch --track t5 HEAD~1; git branch --track t6 nope

git -c branch.autoSetupMerge=always branch a1 main; git -c branch.autoSetupMerge=false branch a2 origin/side; git -c branch.autoSetupMerge=simple branch a3 origin/side; git -c branch.autoSetupMerge=simple branch side origin/side; git -c branch.autoSetupMerge=inherit branch a4 side; git config --get-regexp '^branch'

for v in never local remote always bogus; do git -c branch.autoSetupRebase=$v branch r-$v origin/side; git -c branch.autoSetupRebase=$v branch --track l-$v main; done; git config --get-regexp 'rebase$'

git branch -u origin/side wip; git branch -u nope wip; git branch -u origin/nope; git branch -u v1 wip; git branch -u main main; git branch -u side; git branch --unset-upstream; git branch --unset-upstream; git branch --unset-upstream nope; git branch -u origin side; git branch -u origin/side a b; git branch --unset-upstream a b; git branch -u side nope

git branch -vv; git branch -avv; git branch -v --abbrev=0 -r; git branch -v --no-abbrev wip; git branch --list -v 'w*'; git branch -q -vv 't*'

commit three c; git branch -vv; git push -q origin main; commit four d; git reset -q --hard HEAD~2; commit five e; git branch -u origin/main; git branch -vv | grep '^\*'; git status -sb; git push -q origin :side; git fetch -q -p; git branch -vv; git status -sb

git branch -d wip; git branch -d main; git branch -d nope wip; git branch -D nope; git branch -d t1 t1; git branch -d t1 t2; git branch -r -d origin/nope origin/topic/x; git branch -a -d t3; git branch -d; git branch -D; git branch -d -r

git checkout -q -b un; commit un u; git checkout -q main; git branch -d un; git -c advice.forceDeleteBranch=false branch -d un; git branch -u un un; git branch -u main un; git branch -d un; git branch -D un; git checkout -q -b un2; commit un2 u; git push -q -u origin un2; git checkout -q main; git branch -d un2; git branch -d side; git checkout -q -b up2 origin/un2; git checkout -q main; git merge -q --no-edit un2; git reset -q --hard HEAD~1

git branch -m wip2; git branch -m wip2 main; git branch -m nope other; git branch -m main 'bad..x'; git branch -m t3 main; git branch -M t3 main; git branch -m a b c; git branch -c a b c; git branch -c main cp; git config --get-regexp '^branch.cp'; git reflog show cp | cat; git branch -C a1 cp; git reflog show cp; git branch -c cp; git branch -c nope cp3; git branch -m a1; git branch; git branch -m main

git symbolic-ref refs/heads/sym refs/heads/main; git branch -a; git branch -m sym sym2; git branch -c sym sym3; git branch -d sym; git branch; git for-each-ref --format='%(refname) %(symref)' refs/heads/sym

git worktree add -q ../wt -b inwt; git branch; git branch -v | grep inwt; git branch -vv | grep inwt; git branch -d inwt; git branch -f inwt HEAD~1; git branch -m inwt inwt2; git -C ../wt status -sb; git -C ../wt branch | grep '^[*+]'; git worktree remove ../wt; git branch -D inwt2

git branch --contains HEAD~1; git branch --no-contains HEAD; git branch --merged; git branch --merged HEAD~1; git branch --no-merged HEAD~1; git branch --merged main --no-merged HEAD~1; git branch --contains; git branch --contains nope; git branch --points-at main; git branch --points-at v1 --format='%(refname:short)'; git branch --merged HEAD~1 extra; git branch --contains v1 --contains main

git branch --sort=-committerdate --format='%(refname:short) %(upstream:short) %(upstream:track) %(HEAD)|'; git branch --sort=nope; git branch --format='%(nope)'; git -c branch.sort=-refname branch; git branch -i --list 'T*'; git branch --omit-empty --format='%(upstream)'; git branch --column=always; git branch --column --verbose; git -c column.ui=always branch; git -c column.branch=always,dense branch

git branch --show-current; git checkout -q --detach; git branch; git branch --show-current; git branch -v | head -1; git branch --unset-upstream; git branch -u main; git branch -m x; git branch -d a2; git checkout -q HEAD~1; git branch | head -1; git branch --format='%(refname)|%(objectname:short)' | head -1; commit det z; git branch | head -1; git branch keep; git branch --edit-description; git checkout -q main

GIT_EDITOR='sed -i 1s/^/about/' git branch --edit-description; git config branch.main.description; GIT_EDITOR=true git branch --edit-description nope; GIT_EDITOR=true git branch --edit-description main; GIT_EDITOR='sed -i d' git branch --edit-description main; git config branch.main.description; GIT_EDITOR=true git branch --edit-description a b; GIT_EDITOR=false git branch --edit-description

git checkout -q -b rb; git bisect start -q main main~1; git branch | head -2; git branch -d rb; git branch -m rb rb2; git bisect reset -q; git checkout -q rb; GIT_SEQUENCE_EDITOR='sed -i 1s/pick/edit/' git rebase -q -i HEAD~1; git branch | head -1; git branch -m rb rb3; git branch -D rb; git checkout -q main; git rebase --abort; git checkout -q --detach; GIT_SEQUENCE_EDITOR='sed -i 1s/pick/edit/' git rebase -q -i HEAD~1; git branch | head -1; git status | head -5; git rebase --abort; git checkout -q main

git -c core.logAllRefUpdates=false branch nolog; git reflog exists refs/heads/nolog; echo $?; git branch -l lg; git branch --create-reflog lg2; git reflog show lg2; git branch --no-create-reflog lg3; git branch -q --track q1 origin/main; git branch --no-track q2 origin/main; git config branch.q2.merge; git branch --recurse-submodules x

git init -q ../empty; cd ../empty; git branch; git branch x; git branch -m trunk; git symbolic-ref HEAD; git branch -c y; git branch -d trunk; git branch --show-current; git branch -vv; git branch -a; git branch -u x; git status -sb; cd ../r

git clone -q ../up ../c2; cd ../c2; git branch --track m2 origin/main; git branch -r; git branch --delete-merged origin/main; git branch --dry-run -d m2; git branch --dry-run --delete-merged origin/main; git branch -r --merged main; git branch -a --no-merged main; cd ../r
