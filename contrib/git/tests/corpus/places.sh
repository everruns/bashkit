git init

git init

git init -q --bare ../bare

cat ../bare/config

git init -b x ../named

cat ../named/.git/HEAD

git init --separate-git-dir ../sep.git ../work

cat ../work/.git

git init a b

git init --object-format=nope ../q

git init --initial-branch=a..b ../q

git init -q --shared ../sh

git config -f ../sh/.git/config core.sharedRepository

mkdir ../tpl; echo hi >../tpl/hello; git init -q --template=../tpl ../tt

ls ../tt/.git

git init -q -b other .

git config --global init.defaultBranch trunk

git init -q ../tr

cat ../tr/.git/HEAD

git config --global init.defaultBranch main

commit one a; mkdir -p d/e; echo x >d/e/f; git add .; tick; git commit -qm two; cd d/e; git rev-parse --show-toplevel --show-prefix --show-cdup --git-dir --absolute-git-dir --is-inside-work-tree --is-inside-git-dir --is-bare-repository --is-shallow-repository --show-ref-format --show-object-format --git-common-dir --show-superproject-working-tree --shared-index-path

git rev-parse --path-format=relative --git-dir --show-toplevel

git rev-parse --path-format=absolute --git-dir

git rev-parse --git-path objects

git rev-parse --prefix d/ -- f

cd ../../.git; git rev-parse --is-inside-git-dir --is-inside-work-tree

git status

cd objects; git rev-parse --git-dir

cd ../..; git rev-parse HEAD; git rev-parse --short HEAD; git rev-parse --short=10 HEAD; git rev-parse --verify HEAD~1; git rev-parse --verify nope; git rev-parse -q --verify nope; git rev-parse nope; git rev-parse HEAD nope; git rev-parse --symbolic HEAD main; git rev-parse --symbolic-full-name HEAD main; git rev-parse --abbrev-ref HEAD; git rev-parse --abbrev-ref=strict main; git rev-parse --abbrev-ref=loose main; git rev-parse --not HEAD ^HEAD~1; git rev-parse HEAD~1..HEAD; git rev-parse HEAD~1...HEAD; git rev-parse HEAD^!; git rev-parse HEAD^@; git rev-parse --all; git rev-parse --branches; git rev-parse --tags; git rev-parse --remotes; git rev-parse --glob='heads/*'; git rev-parse --exclude=refs/heads/main --all; git rev-parse --default HEAD; git rev-parse --default HEAD -- a; git rev-parse --revs-only HEAD a --stat; git rev-parse --no-revs HEAD a; git rev-parse --flags HEAD --stat; git rev-parse --no-flags HEAD --stat; git rev-parse --sq HEAD a; echo; git rev-parse --sq-quote "a b" c\'d; git rev-parse --since=1700000000; git rev-parse --until=1700000000; git rev-parse --local-env-vars | head -3; git rev-parse --disambiguate=$(git rev-parse HEAD | cut -c1-6); git rev-parse HEAD:a HEAD:./a :a :0:a :1:a

git rev-parse HEAD^{commit} HEAD^{tree} HEAD^{} HEAD^0

git rev-parse HEAD^2

git rev-parse HEAD~5

git rev-parse '@' '@~1'

git rev-parse '@{0}' 'main@{0}'

git rev-parse '@{9}'

git rev-parse '@{u}'

git rev-parse 'main@{upstream}'

git rev-parse '@{push}'

git rev-parse '@{-1}'

git rev-parse ':/one'

git rev-parse 'HEAD^{/one}'

git rev-parse ':/nothing'

git rev-parse HEAD:nope

git rev-parse :nope

git rev-parse a:b

git rev-parse 0000

git rev-parse 'main@{yesterday}'

git rev-parse --end-of-options HEAD

git rev-parse --short nope

git rev-parse -- a

git rev-parse HEAD^{nope}

git worktree list

git worktree add ../wt1

git worktree add -b feat ../wt2 HEAD~1

git worktree add --detach ../wt3

git worktree add ../wt4 feat

git worktree add -f ../wt4 feat

git worktree add ../wt1

git worktree add --orphan -b orph ../wt5

git worktree add --no-checkout -q ../wt6

ls -A ../wt6

git worktree list

git worktree list --porcelain

git worktree list -v

cat ../wt1/.git

cat .git/worktrees/wt1/gitdir .git/worktrees/wt1/commondir .git/worktrees/wt1/HEAD

git branch

git branch -d feat

git checkout wt1

git -C ../wt1 rev-parse --git-dir --git-common-dir --show-toplevel

git -C ../wt1 status -sb

git worktree lock --reason 'keep it' ../wt1

git worktree lock ../wt1

git worktree list

git worktree remove ../wt1

git worktree unlock ../wt1

git worktree unlock ../wt1

echo z >../wt1/z; git worktree remove ../wt1

git worktree remove -f ../wt1

git worktree move ../wt2 ../moved

git worktree list

git worktree move . ../x

rm -rf ../wt3; git worktree list

git worktree prune -n -v

git worktree prune -v

git worktree list --porcelain | grep -c ^worktree

git worktree repair

git worktree remove nope

git worktree nope

git worktree

git config extensions.worktreeConfig true

git -C ../moved config --worktree a.b c

git -C ../moved config a.b

git config a.b

cd /; git status

git rev-parse --git-dir

git --git-dir=/w/r/.git log --oneline -1

git --git-dir=/w/r/.git --work-tree=/w/r status --short

GIT_DIR=/w/r/.git git rev-parse --show-toplevel

GIT_DIR=/w/r/.git GIT_WORK_TREE=/w/r git rev-parse --show-toplevel --is-inside-work-tree

git -C /w/bare rev-parse --is-bare-repository --git-dir

git -C /w/bare status

git -C /w/bare add x

cd /w/work && git rev-parse --git-dir; echo 'gitdir: /nope' >/w/named/bad; mkdir /w/b2; echo garbage >/w/b2/.git; git -C /w/b2 status

echo 'gitdir: nope' >/w/b2/.git; git -C /w/b2 status

mkdir -p /w/b3/.git; git -C /w/b3 status

cd /w/r; GIT_TRACE=1 git status -s 2>&1 | sed 's/^[0-9:.]* git.c:[0-9]* *//' | head -1

GIT_TRACE=../trace git version

sed 's/^[0-9:.]* *//' ../trace

git config core.repositoryformatversion 7

git status

git config -f .git/config core.repositoryformatversion 1

git config -f .git/config extensions.nope 1

git status

git config -f .git/config --unset extensions.nope

git config -f .git/config core.repositoryformatversion 0

git status -s

git config core.bare true

git status

git -c core.bare=false status -s

git config -f .git/config core.bare false

git config core.worktree /w/r/d

git status -s

git config -f .git/config --unset core.worktree

git check-ignore -v a

printf '*.o\n!keep.o\n/top\ndir/\na/**/z\n\\#x\n\\!y\nt[ab]c\n**/deep\nq?\nsp\\ \n' >.gitignore; for f in x.o keep.o top sub/top dir dir/x a/z a/b/c/z '#x' '!y' tac tcc m/n/deep q1 q 'sp ' d/x.o; do git check-ignore -v -n -- "$f"; done

printf 'x.o\nnope\n' | git check-ignore --stdin

git check-ignore -q x.o; echo $?

printf 'x.o\0' | git check-ignore -z -v --stdin | tr '\0' '@'

echo; mkdir -p dir; echo '!x' >dir/.gitignore; git check-ignore -v dir/x

mkdir -p .git/info; echo 'zz' >.git/info/exclude; git check-ignore -v zz

git config core.excludesFile ../ex

echo yy >../ex; git check-ignore -v yy

git check-ignore

git check-ignore --stdin x </dev/null

git check-ignore --no-index a

git status --short --ignored

touch x.o top; git status --short --ignored

git status --ignored

git status --ignored=matching --short

git add x.o; git add -f x.o

git add --ignore-errors -n top

printf '* text=auto\n*.c diff=cpp -merge !text\n[attr]mac x y=1 -z\nm mac\na eol=lf\n' >.gitattributes; git check-attr -a a.c m a

git check-attr diff merge -- a.c

git check-attr --all -z a.c | tr '\0' '@'

echo; printf 'a.c\nm\n' | git check-attr --stdin diff x

git check-attr

git check-attr diff

git check-attr --cached diff a.c

git check-attr --source=HEAD diff a.c

git check-attr 'bad name' -- a
