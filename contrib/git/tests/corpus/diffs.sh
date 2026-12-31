git init -q . && commit one a "$(seq 1 40)" && mkdir d && commit two d/b "$(printf 'int main(void)\n{\n\tint x = 1;\n\treturn x;\n}\n')" && printf 'bin\0ary\n' >bin && ln -s a link && git add . && tick && git commit -qm three

sed -i 's/^10$/ten/;s/^30$/thirty/;5d' a; printf 'int main(void)\n{\n\tint  x = 2;\n\n\treturn x;\n}\n' >d/b; printf 'bin\0other\n' >bin; rm link; ln -s d link; echo new >n; git add -N n

git status --short

git diff

git diff -U1

git diff --stat

git diff --numstat

git diff --shortstat

git diff --summary

git diff --name-only

git diff --name-status

git diff --raw

git diff --raw --abbrev=10

git diff --compact-summary

git diff --patch-with-stat -- a

git diff -s

git diff --exit-code -s; echo $?

git diff --quiet; echo $?

git diff -z --name-only | tr '\0' '@'

echo; git diff -z --numstat | tr '\0' '@'

echo; git diff --cumulative; git diff -w d/b

git diff -b d/b

git diff --ignore-blank-lines d/b

git diff --ignore-space-at-eol d/b

git diff --ignore-cr-at-eol d/b

git diff -I'x' d/b

git diff -W d/b

git diff --inter-hunk-context=30 a

git diff --minimal a

git diff --patience d/b

git diff --histogram d/b

git diff --diff-algorithm=myers d/b

git diff --diff-algorithm=nope d/b

git diff --indent-heuristic --no-indent-heuristic a

git diff --word-diff d/b

git diff --word-diff=porcelain d/b

git diff --word-diff=color d/b | cat -v

git diff --color-words d/b | cat -v

git diff --word-diff-regex=. d/b

git diff --word-diff=none d/b

git diff --color=always | cat -v

git diff --color=always --color-moved d/b | cat -v

git diff --ws-error-highlight=all --color d/b | cat -v

git diff --color=nope

git diff --output-indicator-new='>' --output-indicator-old='<' d/b

git diff --src-prefix=x/ --dst-prefix=y/ d/b

git diff --no-prefix d/b

git diff --default-prefix d/b

git -c diff.noprefix=true diff --stat d/b

git -c diff.mnemonicPrefix=true diff d/b

git diff --line-prefix='| ' d/b

git diff --full-index bin

git diff --binary bin

git diff --text bin | cat -v

git diff -R d/b

git diff --relative=d

cd d; git diff --relative --name-only

git diff --name-only

git diff --no-relative --stat

cd ..; git diff --stat=30

git diff --stat=60,20,2

git diff --stat-width=40 --stat-name-width=5 --stat-graph-width=10

git diff --stat-count=1

git diff --dirstat

git diff --diff-filter=M --name-only

git diff --diff-filter=m --name-only

git diff --ita-invisible-in-index --stat

git diff --ita-visible-in-index --name-status

git diff HEAD~1 --stat

git diff HEAD~1 HEAD

git diff HEAD~2..HEAD --name-status

git diff HEAD~2...HEAD --name-only

git diff HEAD:a a | head -5

git diff HEAD:a HEAD:d/b --stat

git diff nope

git diff HEAD~1 HEAD d

git diff HEAD~1 HEAD -- nope

git diff --merge-base HEAD~1 --name-only

git diff HEAD HEAD~1 HEAD~2

git diff a

git diff --cached

git add a; git diff --cached --stat

git diff --staged HEAD~1 --name-only

git diff --cached nope

git reset -q --hard; printf '1\n2 \n\t 3\n<<<<<<< x\n\n\n' >ws; git add ws; git diff --cached --check; echo $?; git diff --cached --color | cat -v; git -c core.whitespace=tab-in-indent,-trailing-space diff --cached --check; printf 'no end' >ne; git add ne; git diff --cached ne; printf 'no end\n' >ne; git diff ne; git reset -q --hard; rm -f ws ne

git mv a moved && sed -i 1d moved && cp d/b d/copy && git add -A && git diff --cached -M --stat

git diff --cached -M90% --name-status

git diff --cached -M100% --name-status

git diff --cached --no-renames --name-status

git diff --cached -C --find-copies-harder --name-status

git diff --cached -C -C

git diff --cached -D --stat

git diff --cached -M -D HEAD | head -8

git diff --cached -l1 -M --name-status

git -c diff.renames=copies diff --cached --name-status

git diff --cached --summary

git diff --cached --rename-empty --raw

git diff --cached --no-ext-diff --no-textconv --shortstat

git reset -q --hard; git clean -qfd; chmod +x a; git diff

git diff --summary

git add a; git diff --cached --stat

git -c core.fileMode=false status --short

git reset -q --hard; rm a; mkdir a; echo x >a/x; git add -A

git diff --cached --stat

git diff --cached --name-status

git reset -q --hard; rm -r a 2>/dev/null; git checkout -q a; rm link; echo file >link; git diff link

git add link; git diff --cached --summary

git reset -q --hard; rm -f d/b; git diff --stat

git diff -D

git diff -R --stat

git reset -q --hard; printf 'a\nb\n' >x1; printf 'a\nc\n' >x2; git diff --no-index x1 x2; echo $?

git diff --no-index --stat x1 x2

git diff --no-index x1 x1; echo $?

git diff --no-index x1 nope

mkdir y1 y2; cp x1 y1/f; cp x2 y2/f; git diff --no-index y1 y2

printf 'a\nb\n' | git diff --no-index - x2

git diff --no-index x1

cd /; git diff /w/r/x1 /w/r/x2

cd /w/r; rm -r x1 x2 y1 y2; git checkout -q -b l HEAD~1; sed -i 's/^20$/L/' a; echo ll >lf; git add .; tick; git commit -qm left; git checkout -q main; sed -i 's/^20$/R/' a; echo rr >rf; git add .; tick; git commit -qm right; tick; git merge l

git diff

git diff --cc

git diff -c

git diff --base

git diff --ours

git diff --theirs

git diff --name-status

git diff --stat

git diff --raw

git diff HEAD --stat

git ls-files -u

git status

git status --short

git checkout --conflict=diff3 a

cat a | sed -n 18,30p

git checkout --merge a

git checkout --ours a

sed -n 20p a

printf 'both\n' >>a; git diff

git add a; git diff --cached --stat

tick; git commit -qm merged; git show

git show -m --stat

git show --first-parent --stat

git diff-tree --cc HEAD

git diff-tree -c -r HEAD

git log -1 -p --combined-all-paths -c

git diff HEAD^1 HEAD^2 --stat

git diff HEAD^2...HEAD^1 --name-only

git show --dd --format=%h

git show --diff-merges=separate --format=%h --stat

git show --diff-merges=nope

git diff --name-only --no-walk

git diff --nope

git diff -U

git diff -Ux

git diff --stat=x

git diff -M200%

git diff --diff-filter=q

git diff --function-context --stat

git diff --submodule=log

git diff --ignore-submodules

git diff --skip-to=x

git diff --find-object=$(git rev-parse HEAD~2:a) --name-only HEAD~2

git diff -O../nope

git diff --output=../o HEAD~2 --stat

cat ../o

git diff --rotate-to=d/b --name-only HEAD~3 HEAD
