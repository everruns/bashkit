git init -q . && git config maintenance.auto false; git stash; commit one a "$(seq 1 20)" && commit two b && mkdir d && commit three d/f && echo '*.o' >.gitignore && git add . && git commit -qm ign; git stash; git stash list; git stash show; git stash pop; git stash drop; git stash apply; git stash clear; git stash branch x

echo x >>a; git stash push -m 'my note'; git stash list; echo y >>b; git add b; git stash save 'old way'; git stash list; echo z >>d/f; git stash -m third; git stash list --oneline; git stash show; git stash show -p stash@{1}; git stash show 2 --stat; git stash show --name-only; git stash show nope; git stash show 9; git stash show 1 2; git stash show --include-untracked; git stash show --only-untracked

git stash apply --index 1; git status -s; git stash apply 1; git reset -q --hard; git stash apply 1; git status -s; git reset -q --hard; git stash pop 9; git stash pop nope; git stash pop 1; git status -s; git stash list; git reset -q --hard; git stash drop nope; git stash drop 7; git stash drop -q 1; git stash drop; git stash list

echo u >new; echo o >k.o; echo m >>a; git stash -u; ls; git stash show --include-untracked --stat; git stash show --only-untracked --name-only; git stash pop; git status -s; git stash -a; ls; git stash pop -q; git status -s --ignored; git clean -qfdx; git reset -q --hard

echo u >new; git stash -u; echo other >new; git stash pop; git status -s; git stash list; rm new; git stash pop; rm new; git reset -q --hard

echo 1 >>a; echo 2 >>b; echo 3 >new; git stash push -- a; git status -s; git stash push -- nope; git stash push -u -- new; git status -s; git stash push -m only -- b; git stash list; git stash pop -q; git stash pop -q; git stash pop -q; git status -s; git reset -q --hard; rm new

echo 1 >>a; git add a; echo 2 >>a; echo 3 >>b; git stash -k; git status -s; cat a | tail -1; git reset -q --hard; git stash pop --index; git status -s; git stash push --no-keep-index; git stash pop -q; git reset -q --hard

echo 1 >>a; git add a; echo 2 >>b; git stash -S; git status -s; git stash pop; git status -s; git reset -q --hard; git stash -S; echo q >new; git stash -S -u; git stash push --patch --include-untracked; rm new

sed -i 's/^10$/ten/' a; git stash; sed -i 's/^10$/TEN/' a; git commit -qam TEN; git stash pop; git status -s; git ls-files -u | wc -l; git stash list; git stash; git stash apply; git reset -q --hard; git stash pop --index; git reset -q --hard; echo zz >>a; git stash apply; git add a; git stash apply; git reset -q --hard; git stash drop

echo i >>a; git add a; git stash; echo j >>a; git commit -qam j; git stash pop --index; git status -s; git reset -q --hard; git stash clear; git stash clear now

sed -i 's/^10$/ten/;s/^3$/three/;s/^TEN$/ten/' a; printf 'y\nn\n' | git stash -p; git diff --stat; git stash show -p; git reset -q --hard; git stash pop; git diff | grep '^[-+]'; git reset -q --hard; sed -i 's/^3$/three/' a; printf 'n\n' | git stash -p; git status -s; printf 'y\n' | git stash push -p --keep-index -m sel a; git stash list; git reset -q --hard; git stash clear

rm b; git rm -q d/f; echo n >nn; git add nn; git stash; git status -s; git stash pop; git status -s; git reset -q --hard; rm -f nn

chmod +x a; ln -s a lnk; git add lnk; git stash; ls -l a | cut -c1-10; git stash pop -q; git status -s; git reset -q --hard; rm -f lnk; echo x >new; git stash -u; echo y >new; git stash pop; cat new; rm new; git stash pop; git status -s; git clean -qfd; git reset -q --hard

echo c >>a; O=$(git stash create msg); git log -1 --format='%s|%P' $O | wc -w; git status -s; git stash store -m stored $O; git stash list; git stash store nope; git stash store; git stash store -q $O; git stash store -q HEAD; git stash create >/dev/null; git reset -q --hard; git stash create; git stash branch nb; git status -s; git branch --show-current; git stash list; git stash branch; git stash branch nb; git stash branch main 0; git reset -q --hard; git checkout -q main; git stash clear

echo one >>a; git stash -q; echo two >>a; git stash -q; echo un >un; git stash -qu; git stash export --print >../e; wc -l <../e; git stash export --to-ref refs/stashes/me; git log --format=%s refs/stashes/me | head -4; git stash export; git stash export --print --to-ref x; git stash export --print 1 | wc -l; git stash clear; git stash import refs/stashes/me; git stash list; git stash import nope; git stash import HEAD; git stash import; git stash export --print 7

git stash list --format='%gd %gs'; git stash list -1; git stash list -p | head -5; git -c stash.showPatch=true stash show | head -3; git -c stash.showStat=false stash show; git -c stash.showIncludeUntracked=true stash show; git log -1 --format='%gd' -g stash; git rev-parse stash@{0}^3 | wc -l; git stash show --no-stat -p 1 | head -4

git stash nope; git stash -z; git stash list nope; git stash push nope; git stash pop 1 2; git stash -p -S; git stash push --pathspec-from-file=nope; printf 'a\n' >../ps; echo x >>a; echo x >>b; git stash push --pathspec-from-file=../ps; git status -s; git stash push --pathspec-from-file=../ps a; git reset -q --hard; git stash clear

cd d; echo s >>f; echo s >>../a; git stash; git status -s; git stash pop; git stash push f; git status -s; git stash pop -q; git stash push .; git status -s; git stash pop; git reset -q --hard; cd ..; echo s >>a; git -C d stash -q -- ':/a'; git stash pop

git checkout -q -b cf; echo L >a; git commit -qam L; git checkout -q main; echo R >a; git commit -qam R; git merge -q cf; git stash; git stash apply; git stash push -u; git merge --abort; git checkout -q --detach; echo dd >>a; git stash; git stash list; git stash pop; git reset -q --hard; git checkout -q main

git config rebase.autoStash true; echo loc >>b; git rebase -q HEAD~1; git status -s; git config merge.autoStash true; git checkout -q -b as main~1; commit asx zz; git checkout -q b; echo loc >>b; git merge -q --no-edit as; git status -s; git reset -q --hard; echo loc >>a; git merge --autostash --no-edit cf; git status -s; git stash list; git merge --abort; git status -s; git reset -q --hard; git stash list
