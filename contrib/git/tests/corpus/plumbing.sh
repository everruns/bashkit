git init -q . && commit one a && mkdir d && commit two d/b && printf '#!/bin/sh\n' >x && chmod +x x && ln -s a l && git add . && tick && git commit -qm three

echo hello | git hash-object --stdin

echo hello | git hash-object -w --stdin

git hash-object a d/b

git hash-object -t commit a

git hash-object --literally -t bogus a

printf 'a\nd/b\n' | git hash-object --stdin-paths

echo x | git hash-object --path=a --stdin

git hash-object --no-filters a

git hash-object nope

git hash-object -t tree a

git cat-file -t HEAD

git cat-file -s HEAD

git cat-file -p HEAD

git cat-file -p HEAD^{tree}

git cat-file commit HEAD | head -2

git cat-file tree HEAD | wc -c

git cat-file blob HEAD:a

git cat-file -e HEAD:a

git cat-file -e HEAD:nope

git cat-file -p HEAD:d

git cat-file blob HEAD

git cat-file -t nope

printf 'HEAD\nHEAD:a\nnope\nHEAD^{tree}\n' | git cat-file --batch-check

printf 'HEAD:a\nnope\nHEAD:d/b\n' | git cat-file --batch

printf 'HEAD:a rest of it\n' | git cat-file --batch-check='%(objectname) %(objecttype) %(objectsize) %(rest)'

printf 'HEAD:a\n' | git cat-file --batch='%(objectsize:disk) %(deltabase)' >/dev/null

printf 'info HEAD\ncontents HEAD:a\nflush\n' | git cat-file --batch-command

printf 'nope HEAD\n' | git cat-file --batch-command

git cat-file --batch-all-objects --batch-check | sort

git cat-file --batch-all-objects --batch-check='%(objecttype)' --unordered | sort | uniq -c | tr -s ' '

printf 'HEAD:l\nHEAD:l/x\nHEAD:nope\n' | git cat-file --batch-check --follow-symlinks

printf 'HEAD:a\0' | git cat-file -z --batch-check

printf 'HEAD:a\n' | git cat-file --batch-check --buffer

git cat-file --filters HEAD:a

git cat-file --textconv HEAD:a

git cat-file --path=a --filters $(git rev-parse HEAD:a)

git ls-tree HEAD

git ls-tree -r HEAD

git ls-tree -r -t HEAD

git ls-tree -d HEAD

git ls-tree -l HEAD

git ls-tree --name-only HEAD d/

git ls-tree HEAD a x

git ls-tree --object-only HEAD

git ls-tree --abbrev=6 HEAD

git ls-tree -z HEAD | tr '\0' '@'

echo; git ls-tree --format='%(objectmode) %(objecttype) %(objectname) %(objectsize:padded) %(path)%x41' -r HEAD; cd d; git ls-tree HEAD

git ls-tree --full-name HEAD

git ls-tree --full-tree HEAD

cd ..; git ls-tree nope

git ls-tree --format='%(nope)' HEAD

git ls-tree HEAD | git mktree

printf '100644 blob %s\tq\n' "$(git rev-parse HEAD:a)" | git mktree

printf '100644 blob 1111111111111111111111111111111111111111\tq\n' | git mktree

printf '100644 blob 1111111111111111111111111111111111111111\tq\n' | git mktree --missing

printf 'garbage\n' | git mktree

printf '100644 blob %s\tq\n\n100644 blob %s\tr\n' "$(git rev-parse HEAD:a)" "$(git rev-parse HEAD:x)" | git mktree --batch

t=$(git write-tree) && echo "$t" && tick && c=$(echo msg | git commit-tree "$t" -p HEAD -p HEAD~1) && git cat-file -p "$c"

git commit-tree "$t" -m a -m b | git cat-file --batch | tail -4

git commit-tree "$t" -F a

git commit-tree nope -m x

git commit-tree HEAD:a -m x

git commit-tree "$t" -p nope -m x

git commit-tree

git write-tree --prefix=d

git write-tree --prefix=nope

printf 'object %s\ntype commit\ntag t\ntagger A <a@b> 1 +0000\n\nm\n' "$(git rev-parse HEAD)" | git mktag

printf 'object x\n' | git mktag

printf 'object %s\ntype blob\ntag t\ntagger A <a@b> 1 +0000\n\nm\n' "$(git rev-parse HEAD)" | git mktag

git read-tree HEAD~1 && git ls-files -s && git status --short

git read-tree --empty && git ls-files

git read-tree -m HEAD

git read-tree --reset HEAD && git status --short

git read-tree --prefix=copy/ HEAD:d && git ls-files

git read-tree -u --reset HEAD && git ls-files

git read-tree -m -u HEAD HEAD~1 && git status --short && ls

git read-tree -m -u HEAD~1 HEAD

git read-tree -n -m HEAD

git read-tree nope

git read-tree -m HEAD~2 HEAD~1 HEAD && git ls-files -s

git read-tree --reset -u HEAD

git read-tree --index-output=.git/other HEAD && ls .git/other

git ls-files

git ls-files -s d

git ls-files -t

git ls-files -v

git ls-files --eol

git ls-files --abbrev -s

git ls-files -z | tr '\0' '@'

echo; git ls-files --error-unmatch nope; git ls-files --full-name

cd d; git ls-files

git ls-files --full-name

git ls-files ..

cd ..; git ls-files --with-tree=HEAD~1

git ls-files --format='%(objectmode) %(objecttype) %(objectsize) %(stage) %(path) %(eolinfo:index)'

git ls-files --recurse-submodules

git ls-files ':(glob)*' ':!a'

echo new >u; mkdir -p e/f; echo q >e/f/g; echo '*.o' >.gitignore; echo o >t.o; echo o >e/t.o; git ls-files -o

git ls-files -o --exclude-standard

git ls-files -o --directory

git ls-files -o --directory --no-empty-directory --exclude='u'

git ls-files -o -i --exclude-standard

git ls-files -o -X .gitignore

git ls-files -o --exclude-per-directory=.gitignore

git ls-files -c -i -x a

git ls-files -m

echo y >>a; rm x; git ls-files -m

git ls-files -d

git ls-files -mdo -t --exclude-standard

git ls-files -k

git ls-files --deduplicate -cmd

git ls-files -i

git update-index a

git update-index --add u

git update-index x

git update-index --remove x

git ls-files -s

git update-index --chmod=+x a && git ls-files -s a

git update-index --cacheinfo 100644,"$(git rev-parse HEAD:a)",n1 --add

git update-index --add --cacheinfo 100644 "$(git rev-parse HEAD:a)" n2

git update-index --force-remove n1

git update-index --assume-unchanged a

git ls-files -v

git update-index --no-assume-unchanged a

git update-index --skip-worktree a

git ls-files -t

git status --short

git update-index --no-skip-worktree a

git update-index --refresh

git update-index --really-refresh -q

git update-index nope

git update-index --ignore-missing --refresh

git update-index --verbose --add u .gitignore

git update-index --again

git update-index --show-index-version

git update-index --index-version 4 && git update-index --show-index-version

git update-index --index-version 9

git update-index --index-version 2

printf '100644 %s 0\tz1\n0 0000000000000000000000000000000000000000\tn2\n' "$(git rev-parse HEAD:a)" | git update-index --index-info && git ls-files

printf 'u\0' | git update-index -z --stdin

printf 'u\n' | git update-index --force-remove --stdin

git ls-files

git update-index --info-only --add u

git reset -q --hard; git diff-index HEAD

echo z >>a; git diff-index HEAD

git diff-index --cached HEAD

git add a; git diff-index --cached HEAD

git diff-index --cached -p HEAD

git diff-index --name-status --cached HEAD~1

git diff-index -m HEAD~1 --stat

git diff-index --merge-base HEAD~1

git diff-index

git diff-files

echo w >>a; git diff-files

git diff-files -p

git diff-files -q --name-only

git diff-files -0 -p

git diff-files --exit-code; echo $?

git diff-tree HEAD

git diff-tree HEAD~1 HEAD

git diff-tree -r HEAD~2 HEAD

git diff-tree -t -r HEAD~2 HEAD

git diff-tree --root HEAD~2

git diff-tree -s HEAD

git diff-tree --no-commit-id --name-only -r HEAD

git diff-tree -p HEAD~1

git diff-tree --pretty HEAD~1

git diff-tree -v HEAD~1

git rev-list HEAD | git diff-tree --stdin -r --name-status

echo "$(git rev-parse HEAD^{tree}) $(git rev-parse HEAD~1^{tree})" | git diff-tree --stdin

git diff-tree --always --name-only HEAD

git diff-tree nope

git diff-tree HEAD~1 HEAD -- a

git diff-tree -z HEAD | tr '\0' '@'

git rev-list HEAD

git rev-list --count HEAD

git rev-list --parents HEAD

git rev-list --children HEAD

git rev-list --timestamp HEAD

git rev-list --max-count=1 --objects HEAD

git rev-list --objects --object-names HEAD~2

git rev-list --objects --no-object-names HEAD~2

git rev-list --objects-edge HEAD~1..HEAD

git rev-list --header -1 HEAD | tr '\0' '@'

git rev-list --pretty=oneline HEAD

git rev-list --format=%s --no-commit-header HEAD

git rev-list --format=%s HEAD

git rev-list --bisect HEAD

git rev-list --bisect-vars HEAD

git rev-list --bisect-all HEAD

git rev-list --quiet HEAD

git rev-list --left-right --count HEAD~1...HEAD

git rev-list --left-right HEAD~1...HEAD

git rev-list --boundary HEAD~1..HEAD

git rev-list --disk-usage HEAD >/dev/null

git rev-list

git rev-list --all --not HEAD~1

git rev-list --max-parents=0 HEAD

git rev-list --use-bitmap-index --count HEAD

git rev-list --stdin <a

echo HEAD~1 | git rev-list --stdin

git rev-list --oneline --graph HEAD

git rev-list --no-walk HEAD~1 HEAD

git rev-list --reverse HEAD

git rev-list -n1 --skip=1 HEAD

git rev-list --exclude='refs/heads/*' --all --count

git unpack-file HEAD:a >n

cat "$(cat n)"

rm -f .merge_file_* n; git merge-base HEAD HEAD~1

git merge-base --is-ancestor HEAD~1 HEAD; echo $?

git merge-base --is-ancestor HEAD HEAD~1; echo $?

git merge-base --all HEAD HEAD~1

git merge-base --octopus HEAD HEAD~1 HEAD~2

git merge-base --independent HEAD HEAD~1

git merge-base --fork-point main HEAD

git merge-base HEAD

git merge-base nope HEAD

printf '1\n2\n3\n4\n5\n' >o; sed s/2/two/ o >p

sed s/2/TWO/ o >q

sed s/5/five/ o >r

git merge-file -p p o r

git merge-file -p p o q; echo $?

git merge-file -p --diff3 p o q

git merge-file -p --zdiff3 p o q

git merge-file -p --ours p o q

git merge-file -p --theirs p o q

git merge-file -p --union p o q

git merge-file -p -L A -L B -L C p o q

git merge-file -p --marker-size=3 p o q

git merge-file -q p o q

cat p

git merge-file p nope q

git merge-file --object-id -p HEAD:a HEAD:a HEAD:d/b

git var GIT_AUTHOR_IDENT

git var GIT_COMMITTER_IDENT

git var GIT_EDITOR

PAGER=cat git var GIT_PAGER

git var GIT_DEFAULT_BRANCH

PAGER=cat git var -l | grep ^GIT_ | grep -v 'ATTR\|CONFIG\|SHELL\|HOSTNAME'

git var nope

git stripspace <a

printf '\n\n x  \n\n\n# c\ny\n\n' | git stripspace

printf '# c\ny\n' | git stripspace -s

printf 'y\n\nz\n' | git stripspace -c

printf 'a\nbb\nccc\ndddd\n' | git column --mode=column --width=20

printf 'a\nbb\nccc\ndddd\n' | git column --mode=row --width=20 --padding=3 --indent='> '

printf 'a\nbb\n' | git column --mode=plain

printf 'a\nbb\n' | git column --mode=nope

printf 'a\nbbbbbbb\nc\nd\n' | git column --mode=column,dense --width=12 --nl='|
'

git count-objects

git count-objects -v | grep -v size

git count-objects -H | sed 's/,.*//'

git --version

git version --build-options | head -1

git nope

git stats

git --exec-path=/x --exec-path

git --html-path >/dev/null

git -p version

git --no-pager version

git --bare rev-parse --is-bare-repository

git -C d rev-parse --show-prefix

git -C nope version

git --git-dir=/nope status

git --work-tree=d status --short

git --nope

git -c

git --literal-pathspecs ls-files 'a*'

git --glob-pathspecs ls-files 'a*'

git --icase-pathspecs ls-files A

git --noglob-pathspecs ls-files 'a*'

git --no-optional-locks status --short

git --no-advice status | head -3

git --namespace=x for-each-ref

git --super-prefix=x status

git config alias.st 'status --short' && git st

git config alias.hi '!echo hi "$@"' && git hi there

git config alias.loop loop

git loop

git config alias.a1 a2

git config alias.a2 a1

git a1

git config alias.q 'log --format="%s x" -1' && git q

git config alias.bad 'log "'

git bad

git help st

git comit
