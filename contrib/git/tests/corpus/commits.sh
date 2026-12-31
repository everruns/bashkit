git init -q . && git commit -m empty

git commit --allow-empty -m first

echo a >a; git commit -m x

git add a; git status

tick; git commit -m 'add a' -m $'more words\n\n- list'; git log -1 --format=%B

git commit -m again

git commit --allow-empty-message --allow-empty -m ''

git log -1 --oneline

echo b >>a; git commit

git commit -m x --dry-run

git commit --short

git commit --porcelain

git commit --long

git commit -a --dry-run --branch --short

tick; git commit -am 'change a'; git show --stat --format=fuller

echo c >c; echo d >d; git add c; tick; git commit -m 'only d' d; git add d; echo cc >>c; tick; git commit -m 'only d' d; git status --short

tick; git commit -i c -m 'and c'; git status --short

git commit -o -m x

git commit -a -m x d

echo e >>d; tick; git commit --only d -m onlyd -q; git log --oneline -3

tick; git commit --amend -m 'amended'; git commit --amend --no-edit

git log -1 --format='%s %ad %cd'

tick; git commit --amend --reset-author --no-edit -q; git log -1 --format='%ad %cd'

git commit --amend --author='X Y <x@y>' --date='2001-02-03 04:05:06 +0100' --no-edit

git log -1 --format='%an %ae %ad'

git commit --amend --author=nope --no-edit

git commit --amend --author=Thor --no-edit

git log -1 --format=%an

git commit --amend --date=nope --no-edit

git commit --amend -m x --fixup HEAD

tick; git commit --allow-empty -q -C HEAD~1; git log -1 --format=%s

git commit --allow-empty -q --reuse-message=nope

echo f >>d; git commit -a --fixup HEAD~1 -q

git log -1 --format=%s

echo f >>d; git commit -a --squash HEAD~1 -m extra -q

git log -1 --format=%B

echo f >>d; git commit -a --fixup=amend:HEAD~3 -m reworded -q

git log -1 --format=%B

git commit --fixup=reword:HEAD~3 -m new -q

git log -1 --format=%B

git commit --fixup=nope:HEAD

echo g >>d; git commit -a -s -m 'signed' -q

git log -1 --format=%B

git commit --allow-empty -s -m $'signed\n\nSigned-off-by: C O Mitter <committer@example.com>' -q

git log -1 --format=%B

git commit --allow-empty -m 'with' --trailer 'Acked-by: A' --trailer k=v -q

git log -1 --format=%B

printf 'from file\n# note\n\n\nend  \n' >../m; git commit --allow-empty -F ../m -q

git log -1 --format=%B

git commit --allow-empty -F ../m --cleanup=verbatim -q

git log -1 --format=%B

git commit --allow-empty -F ../m --cleanup=strip -q

git log -1 --format=%B

git commit --allow-empty -F ../m --cleanup=whitespace -q

git commit --allow-empty -F ../m --cleanup=scissors -q

git commit --allow-empty -F ../m --cleanup=nope

echo in | git commit --allow-empty -F - -q

git log -1 --format=%B

git commit --allow-empty -F nope

printf 'tmpl\n' >../t; EDITOR='sh -c "cat \$1 >&2; echo edited >>\$1" x' git commit --allow-empty -t ../t

git log -1 --format=%B

git commit --allow-empty -t ../t

git commit --allow-empty -v -e -m 'keep me'

EDITOR='sh -c "cat \$1 >&2" x' git commit --allow-empty -v -e -m 'keep me' --status

EDITOR=false git commit --allow-empty

git config commit.verbose true

echo v >>d; EDITOR='sh -c "cat \$1 >&2" x' git commit -a -e -m vv

git config --unset commit.verbose

GIT_EDITOR='sh -c "cat \$1 >&2" x' git commit --amend

git config commit.cleanup nope

git commit --allow-empty -m x

git config --unset commit.cleanup

mkdir -p .git/hooks; printf '#!/bin/sh\necho pre; test ! -f no\n' >.git/hooks/pre-commit; printf '#!/bin/sh\necho "msg $#"; echo "Hook: yes" >>"$1"\n' >.git/hooks/commit-msg; printf '#!/bin/sh\necho "prep $2 $3"\n' >.git/hooks/prepare-commit-msg; printf '#!/bin/sh\necho post\n' >.git/hooks/post-commit

chmod +x .git/hooks/*; tick; git commit --allow-empty -m hooked; git log -1 --format=%B

touch no; git commit --allow-empty -m stopped

git commit --allow-empty -n -m 'not stopped'

git commit --allow-empty --no-post-rewrite -n -m q -q

rm no; tick; git commit --amend --no-edit; chmod -x .git/hooks/post-commit; git commit --allow-empty -m x

git config core.hooksPath ../none

git commit --allow-empty -m nohooks

git config --unset core.hooksPath

rm .git/hooks/*; git commit --allow-empty -q -m 'x' --author='A <a@b>' --date=@1700000000

git log -1 --format='%an %at'

git commit --allow-empty -m 'long' --no-status --quiet

git commit --nope

git commit -m

git commit --allow-empty -m a -F b

git commit -c HEAD --allow-empty -q

git log -1 --format=%s

git commit --allow-empty -u no -m x

echo unt >unt; git commit -uno

git commit -uall

git commit --pathspec-from-file=nope -m x

echo d >../ps; echo h >>d; git commit --pathspec-from-file=../ps -m ps -q

git log -1 --name-only --format=%s

( unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL; git config user.useConfigOnly true; git commit --allow-empty -m who; git config user.name N; git config user.email n@e; git commit --allow-empty -q -m who; git log -1 --format='%an %ce'; git config author.name AN; git config committer.email c@e; git commit --allow-empty -q -m who; git log -1 --format='%an %ae %cn %ce' )

printf 'subject\n\nbody\n\nAcked-by: A\n' | git interpret-trailers --trailer 'Signed-off-by: B'

printf 'subject\n\nAcked-by: A\nX: y\n' | git interpret-trailers --parse

printf 's\n\nA: 1\n' | git interpret-trailers --if-exists replace --trailer A=2

printf 's\n\nA: 1\n' | git interpret-trailers --if-exists addIfDifferent --trailer A=1 --trailer A=2

printf 's\n\nA: 1\n' | git interpret-trailers --if-exists doNothing --trailer A=2

printf 's\n\nA: 1\nB: 2\n' | git interpret-trailers --if-exists add --where start --trailer A=3

printf 's\n\nA: 1\nB: 2\n' | git interpret-trailers --where after --trailer A=3

printf 's\n\nA: 1\nB: 2\n' | git interpret-trailers --where before --trailer B=3

printf 's\n' | git interpret-trailers --if-missing doNothing --trailer A=3

printf 's\n\nA:\n' | git interpret-trailers --trim-empty

printf 's\n\nA: 1\n  two\n' | git interpret-trailers --unfold --only-trailers

printf 's\n\nA: 1\n---\nx\n' | git interpret-trailers --trailer B=1

printf 's\n\nA: 1\n---\nx\n' | git interpret-trailers --no-divider --trailer B=1

printf 's\n\nA: 1\n' >../tr; git interpret-trailers --in-place --trailer C=1 ../tr

cat ../tr

git config trailer.sign.key 'Signed-off-by: '

git config trailer.sign.ifexists addIfDifferentNeighbor

git config trailer.sign.command 'echo cmd'

printf 's\n' | git interpret-trailers --trailer 'sign: Z'

printf 's\n\nA: 1\n' | git interpret-trailers --only-input --only-trailers

git config trailer.separators '=:'

printf 's\n\nA= 1\n' | git interpret-trailers --parse

git interpret-trailers nope

printf 's\n' | git interpret-trailers --trailer ''

printf 's\n' | git interpret-trailers --if-exists nope
