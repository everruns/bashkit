cd /w/r; git for-each-ref

git status --porcelain=v2 --branch

git ls-files -s

git reflog show --all 2>/dev/null | sort

find . -name .git -prune -o -type f -print | LC_ALL=C sort | while read -r f; do printf '== %s\n' "$f"; cat "$f"; done

cat .git/HEAD
