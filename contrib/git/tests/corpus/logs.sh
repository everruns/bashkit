git init -q . && commit one a "$(seq 1 30)" && commit two b && git checkout -q -b side && commit 'side: work (#1)' c && tick && printf 'Subject line\n\nBody text here\nmore body\n\nSigned-off-by: A <a@b>\nReviewed-by: C <c@d>\n' | git commit -q --allow-empty -F - && git checkout -q main && commit three a "$(seq 1 30 | sed 's/^15$/fifteen/')" && tick && git merge -q --no-ff -m 'Merge side' side && git tag v1 && git tag -a -m x v2 HEAD~1 && git mv b e && git commit -qm rename

for f in oneline short medium full fuller reference email mboxrd raw; do echo "== $f"; git log -2 --pretty=$f HEAD~1; done

git log -1 --format='%H %h %T %t %P %p' HEAD~1

git log -1 --format='%an %aN %ae %aE %al %aL %ad %aD %at %ai %aI %as %ah'

git log -1 --format='%cn %cN %ce %cE %cl %cL %cd %cD %ct %ci %cI %cs'

git log --format='%d|%D|%s|%f|%e|%S|%m|%G?|%GK|%GS|' --all

git log -1 --format='%b|%B|%N|%gD|%gs' side

git log -1 --format='%(trailers)' side

git log -1 --format='%(trailers:only)|%(trailers:key=signed-off-by)|%(trailers:key=Reviewed-by,valueonly)|%(trailers:unfold,separator=%x2C )|%(trailers:keyonly)|%(trailers:key_value_separator=~)|%(trailers:nope)' side

git log -3 --format='%(decorate)|%(decorate:prefix=[,suffix=],separator=;,pointer=>,tag=T:)|%(describe)|%(describe:tags)|%(describe:abbrev=4,match=v1)'

git log -3 --format='%<(10)%s|%<(6,trunc)%s|%<(6,ltrunc)%s|%<(6,mtrunc)%s|%>(10)%s|%><(10)%s|%>>(10)%s|%<|(20)%s|%>|(30)%s|'

git log -1 --format='%w(20,2,4)%B|%w(0)x' side

git log -1 --format='%x41%n%%%C(red)r%Creset%C(auto)%h%C(bold blue)%Cgreen'

git log -1 --color=always --format='%C(red)r%Creset%C(auto)%h%d%C(bold blue)x%C(always,green)g' | cat -v

git log -2 --format='%+s%-b%s% d%+N|'

git log --format='tformat:%h' -2

git log --format='format:%h' -2

echo; git log -z --format=%s -3 | tr '\0' '@'

echo; git log --pretty='%s' -1; git log --pretty=nope -1

git config pretty.mine 'format:<%s>' && git log --pretty=mine -2

echo; git log --format='%nope %s' -1; git log --oneline --graph --all

git log --graph --format='%h %s%n%b' -4

git log --graph --stat -4

git log --graph -p -2 --format=%s

git log --graph --oneline --no-merges

git log --graph --left-right --oneline side...main

git log --graph --boundary --oneline side..main

git log --oneline --decorate=full -3

git log --oneline --decorate=short -3

git log --oneline --no-decorate -1

git log --oneline --decorate --decorate-refs='refs/tags/*' -3

git log --oneline --decorate --decorate-refs-exclude='refs/tags/v1' -3

git log --clear-decorations --oneline --decorate -1

git log --oneline --source --all -3

git log --oneline --parents -2

git log --oneline --children -2

git log --oneline --abbrev=10 -1

git log --oneline --no-abbrev-commit -1

git log --abbrev-commit -1

git log --oneline --author=Thor

git log --oneline --author=nobody

git log --oneline --committer=Mitter -1

git log --oneline --grep=side

git log --oneline --grep=SIDE -i

git log --oneline --grep=o --grep=side --all-match

git log --oneline --invert-grep --grep=o

git log --oneline --grep='(#1)' -F

git log --oneline -E --grep='t(wo|hree)'

git log --oneline -G fifteen

git log --oneline -S fifteen

git log --oneline -S'fif.*' --pickaxe-regex

git log --oneline --pickaxe-all --stat -S fifteen

git log --oneline --since='2023-11-14 22:20 +0000'

git log --oneline --until=1700000200

git log --oneline --after=1700000200 --before=1700000400

git log --oneline --since-as-filter=1700000200

git log --oneline --first-parent

git log --oneline --merges

git log --oneline --no-merges

git log --oneline --min-parents=2

git log --oneline --max-parents=0

git log --oneline --topo-order

git log --oneline --date-order

git log --oneline --author-date-order

git log --oneline --reverse

git log --oneline --skip=2 -2

git log --oneline side..main

git log --oneline side...main --left-right

git log --oneline --left-only side...main

git log --oneline --cherry-pick --right-only side...main

git log --oneline --cherry-mark side...main

git log --oneline --cherry side...main

git log --oneline main ^side

git log --oneline main --not side

git log --oneline --branches=si*

git log --oneline --tags -1

git log --oneline --glob=heads/s*

git log --oneline --remotes

git log --oneline -g -2

git log --walk-reflogs --date=iso -2

git log --oneline --ancestry-path=side HEAD~3..HEAD

git log --oneline --ancestry-path v2..HEAD

git log --oneline --simplify-by-decoration

git log --oneline --boundary side..main

git log --oneline --exclude-first-parent-only side

git log --oneline --no-walk=unsorted side main

git log --oneline -- a

git log --oneline --full-history -- a

git log --oneline --full-history --simplify-merges -- a

git log --oneline --dense -- c

git log --oneline --sparse -- c

git log --oneline --show-pulls -- c

git log --oneline --follow -- e

git log --oneline --follow --name-status -- e

git log --oneline --remove-empty -- b

git log --oneline -- nope

git log nope

git log --oneline ':(exclude)a'

git log --oneline --full-diff --stat -- a

for d in default iso iso-strict rfc short raw unix local human format:%Y-%m-%d_%H:%M:%S_%z iso-local format-local:%c nope; do echo "$d $(git log -1 --format=%ad --date=$d HEAD~1 2>&1)"; done

git log -1 --date=format:'%a %A %b %B %d %e %j %u %w %y %H %I %M %S %p %% %s %Z %F %T %D %n' --format=%ad

git -c log.date=short log -1 | sed -n 3p

git log -1 --relative-date --format=%ad >/dev/null

git show

git show --stat

git show -s

git show HEAD~1

git show --format=%s -m HEAD~1

git show --format=%s -c HEAD~1

git show --format=%s --cc HEAD~1

git show --format=%s --diff-merges=first-parent --stat HEAD~1

git show --format=%s --no-diff-merges HEAD~1

git show HEAD:a | head -2

git show HEAD:

git show HEAD^{tree}

git show v2 --stat

git show nope

git show HEAD:nope

git show --name-only --format= HEAD

git show --raw --format=%h

git show --oneline side main

git show :a | tail -1

git show --format='%h' --patch-with-stat HEAD~2

git log --stat -2 --format=%s

git log --numstat -2 --format=%s

git log --shortstat -2 --format=%s

git log --summary -2 --format=%s

git log --name-status -3 --format=%s -M

git log --no-renames --name-status -1 --format=%s

git log --raw -1 --format=%s

git log --patch-with-raw -1 --format=%s

git log --compact-summary -2 --format=%s

git log -m --first-parent --stat -3 --format=%s

git log -p -U0 -3 --format=%s -- a

git log --diff-filter=A --name-only --format=%s

git log --diff-filter=R --name-only --format=%s

git log --root -p --format=%s HEAD~4 | tail -5

git log --stat=40,10 -1 --format=%s HEAD~2

git log --check -1

git log --word-diff -1 --format=%s HEAD~2

git shortlog HEAD

git shortlog -s HEAD

git shortlog -sn HEAD

git shortlog -e HEAD

git shortlog -c HEAD

git shortlog --group=trailer:signed-off-by HEAD

git shortlog --group=author --group=committer -s HEAD

git shortlog --group=format:%as HEAD

git shortlog --format='%h %s' HEAD

git shortlog -w30,2,4 HEAD

git log | git shortlog

git log | git shortlog -s

git shortlog --nope

printf 'New <new@x> <author@example.com>\n' >.mailmap; git shortlog -se HEAD

git log -1 --format='%an %aN %aE'

git log -1 --use-mailmap | head -3

git log -1 --no-mailmap | sed -n 2p

git check-mailmap 'X <author@example.com>'

git check-mailmap '<nope@x>'

echo 'Y <author@example.com>' | git check-mailmap --stdin

git check-mailmap nope

rm .mailmap; git describe

git describe --tags

git describe --long

git describe --abbrev=0

git describe --abbrev=4

git describe --all

git describe --exact-match

git describe --match='v1' --tags

git describe --exclude='v1' --tags

git describe --always HEAD~5

git describe HEAD~5

git describe --contains HEAD~3

git describe --contains nope

git describe --candidates=0 HEAD

git describe --first-parent --tags

echo >>a; git describe --dirty

git describe --dirty=-x --tags

git describe --broken

git describe HEAD:a

git describe --dirty HEAD

git checkout -q a; git whatchanged --i-still-use-this -1

git cherry side main

git cherry -v main side

git cherry -v side main HEAD~3

git cherry nope

git rev-parse --verify HEAD~2^2~1

git log --oneline -1 ':/two'

git log --oneline -1 'HEAD^{/side}'

git log --oneline -1 HEAD^@

git log --oneline HEAD~1^!

git log --oneline HEAD~1^-

git log --oneline HEAD~1^-1

git log -1 --encoding=ISO-8859-1 --format=%s

git log --oneline -n 0

git log --oneline -n -1 | wc -l

git log --oneline -x

git log --oneline --max-count=nope

git checkout -q --orphan alone; commit alone z; git log --graph --oneline --all

git log --graph --all --format=%s%n%b --no-graph-indent -3

for n in 1 2 3 4 5 6; do git checkout -q --orphan r$n; commit root$n z$n; done; git log --graph --oneline r1 r2 r3 r4 r5 r6

git checkout -q r1; commit on1 q; git log --graph --oneline r1 r2 r3 r4 r5 r6

git -c log.graphIndent=false log --graph --oneline r1 r2 main

git merge -q --allow-unrelated-histories -m both r2 r3; git log --graph --oneline HEAD r4 r5

git rev-list --graph --all | sed 's/[0-9a-f]\{40\}//'

git describe HEAD:nope; git describe HEAD:q

git log --graph --stat --format=%s HEAD r6
