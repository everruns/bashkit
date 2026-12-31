# push, to repositories next to ours.
git init -q --bare ../up.git; git init -q; commit one a; commit two a; git branch topic HEAD~1

git push

git remote add origin ../up.git; git push

git push -u origin main; git status -sb; git config --get-regexp branch

git push; git push -v; git push -q; git push --porcelain

commit three a; git push --dry-run; git push; git reflog show origin/main

git push origin topic v1; git push origin nope; git push origin nope:x topic

git push origin topic; git tag light; git tag -a -m ann v1.0; git push origin light v1.0; git push --tags; git push origin tag v1.0

git push origin topic:refs/heads/a/b HEAD:refs/custom/x main~1:refs/heads/old; git push origin main~1:zz; git push origin main:zz light:yy

git for-each-ref; git -C ../up.git for-each-ref

git commit -q --amend -m 'three again'; git push; git push --force; git log -1 --format=%s origin/main

git commit -q --amend -m 'three, third time'; git push origin +main; git reflog show origin/main

git clone -q ../up.git ../other; cd ../other; commit other b; git push; cd ../r; commit mine c; git push

git fetch; git push; git pull -q --no-rebase --no-edit; git push

git tag -f light HEAD; git push origin light; git push -f origin light; git push origin light; git push --porcelain origin main:old light:refs/tags/v1.0

git push origin :topic; git push origin --delete a/b nope; git push -d origin old; git push -d origin; git push --delete origin a:b; git push --delete --tags origin x

git push origin --delete yy zz; git branch -r

git checkout -q -b feature; commit f f; git push; git -c push.default=current push; git -c push.default=nothing push

git -c push.default=upstream push; git -c push.autoSetupRemote=true push; git config --get-regexp branch.feature

git checkout -q -b local -t origin/feature; commit g f; git push; git -c push.default=upstream push; git push origin HEAD; git push origin @:refs/heads/again

git -c push.default=matching push -v; git push origin :

git checkout -q --detach; git push; git push origin HEAD; git push origin HEAD:refs/heads/det; git checkout -q main

git push --all --dry-run; git push --all; git push --all origin main; git push --mirror origin main; git push --mirror --all

git push --force-with-lease=main:HEAD~1 origin main~1:main; git push --force-with-lease=main origin main~1:main; git push --force-with-lease origin main

cd ../other; git pull -q; commit more b; git push -q; cd ../r; git commit -q --amend -m rewritten; git push --force-with-lease; git push --force-with-lease=main: origin main; git fetch -q; git push --force-with-lease --force-if-includes origin main; git push --force-with-lease origin main

git config remote.origin.push refs/heads/main:refs/heads/mapped; git push; git push origin main; git config --unset remote.origin.push

git push --atomic origin main~1:main topic:newone; git push --atomic origin topic:newone main:other

git push --prune origin 'refs/heads/*:refs/heads/*'; git push --dry-run --porcelain --prune origin 'refs/heads/m*:refs/heads/*'

commit h a; git tag -a -m h h1; git tag h2; git push --follow-tags; git push --no-follow-tags

git push nowhere main; git push origin/main; git push ../nope main; git push ''; git push origin 'a b'; git push origin main:'x y'; git push origin tag

git init -q ../work; cd ../work; commit w w; cd ../r; git push ../work main; git push ../work main:incoming -f; git push -f ../work main

cd ../work; git config receive.denyCurrentBranch updateInstead; git status -s; cd ../r; git push -f ../work main; cat ../work/a; git -C ../work status -s; commit i a; echo dirty > ../work/w; git push ../work main

cd ../work; git config receive.denyCurrentBranch ignore; git config receive.denyDeletes true; git config receive.denyNonFastForwards true; cd ../r; git push ../work main; git push ../work :incoming; git push -f ../work main~1:main

mkdir -p .git/hooks; printf '#!/bin/sh\necho "pre-push $1 $2"; cat\nexit ${FAIL:-0}\n' > .git/hooks/pre-push; chmod +x .git/hooks/pre-push; commit j a; FAIL=1 git push; git push origin main topic:t2; git push --no-verify origin :t2; chmod -x .git/hooks/pre-push

git config advice.ignoredHook false; mkdir -p ../up.git/hooks; printf '#!/bin/sh\necho "update $1"\ncase $1 in *bad*) echo "no bad names" >&2; exit 1;; esac\n' > ../up.git/hooks/update; printf '#!/bin/sh\necho post; cat\n' > ../up.git/hooks/post-receive; chmod +x ../up.git/hooks/update ../up.git/hooks/post-receive; git push origin main:good main:bad

git push --atomic origin main:good2 main:bad2; printf '#!/bin/sh\necho pre; cat; echo; exit 1\n' > ../up.git/hooks/pre-receive; chmod +x ../up.git/hooks/pre-receive; git push origin main:good3; mv ../up.git/hooks ../up.git/hooks-off

git config remotes.both 'origin work'; git remote add work ../work; git push both main:twice; git push --atomic both main:twice; git config remote.origin.pushurl ../up.git; git config --add remote.origin.pushurl ../work; git push -v origin main:thrice

git push -o "a" origin main:opt; git push --repo=work main; git push -u origin main:elsewhere light; git config --get-regexp branch.main

git -C ../up.git for-each-ref; git -C ../up.git fsck
