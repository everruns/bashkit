git init

echo hello > a.txt; mkdir -p d/e; echo deep > d/e/f.txt; git status

git add .; git status

git commit -m 'First commit'

git log

echo more >> a.txt; git diff

git status -s

git commit -am 'Second' -m 'With a body'

git log --oneline --stat

git show

rm d/e/f.txt; git status

git checkout -- d/e/f.txt; ls d/e

git mv a.txt b.txt; git status

git diff --cached

git diff --cached -M --stat

git commit -m rename; git log --follow --oneline -- b.txt

git log --graph --oneline --all

git cat-file -p HEAD; git cat-file -p HEAD^{tree}; git cat-file -t HEAD:b.txt

git frobnicate

git log nosuch

git fsck --strict
