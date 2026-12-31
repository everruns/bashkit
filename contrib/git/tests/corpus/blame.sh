git init -q; seq 1 12 > f; git add f; commit one g; seq 1 5 > f; echo new >> f; seq 6 12 >> f; git add f; git commit -qm two; tick; sed -i 's/^9$/nine/' f; GIT_AUTHOR_NAME='Bé Long Name' git commit -qam three; git blame f

git blame -L3,8 f; git blame -L,2 f; git blame -L 11 f; git blame -L /new/,+2 f; git blame -L 5,-2 -L /nine/ f

git blame -L 99 f; git blame -L 3,x f; git blame -L /none/ f; git blame -L 0,1 f; git blame -L 2,+0 f

git blame -s f; git blame -e f; git blame -t f; git blame -l -L1,2 f; git blame -n -f -L4,8 f; git blame --abbrev=12 -L1,1 f; git blame --abbrev=40 -L1,1 f; git blame --no-abbrev -L1,1 f; git blame --abbrev=1 -L1,1 f

git blame -b f; git blame --root f; git blame -c f; git annotate f; git blame -p f

git blame --line-porcelain -L5,7 f; git blame --incremental f

for d in iso short raw unix rfc iso-strict default format:%Y; do git blame -L6,6 --date=$d HEAD -- f; done

git blame HEAD~1 f; git blame f HEAD~1; git blame -- f HEAD~1; git blame HEAD~1.. -- f; git blame ^HEAD~1 HEAD -- f; git blame --since=2023-11-14T22:17:00Z HEAD -- f

git blame 2>&1 | head -1; git blame none; git blame HEAD -- none; git blame nothing -- f; git blame HEAD HEAD~1 -- f

echo work >> f; git blame -s f; git blame -s --contents g f; echo stdin | git blame -s --contents - f; echo stdin | git blame -s --contents - HEAD~1 -- f; git blame -p -L13,14 f | grep -v time; git checkout f

mkdir d; git mv f d/f; tick; git commit -qm move; git blame d/f; cd d; git blame -L1,6 f; git blame -f -L6,6 f; cd ..; git blame --porcelain -L6,7 d/f; git blame --no-follow -s d/f

printf 'int one(void)\n{\n\tint a = 1;\n\treturn a + 100000;\n}\n\nint two(void)\n{\n\tint bbbbbbbb = 22222222;\n\treturn bbbbbbbb * 33333333;\n}\n' > a.c; git add a.c; tick; git commit -qm c; git blame -s -L :two a.c; git blame -s -L :one a.c; git blame -L :zero a.c; git blame -L ^:one -L :two -s a.c

{ sed -n 7,11p a.c; echo; sed -n 1,5p a.c; } > t; mv t a.c; tick; git commit -qam swap; git blame -s a.c; git blame -s -M a.c; git blame -s -M10 a.c; git blame -s -M100 a.c

sed -n 7,11p a.c > b.c; sed -n 1,5p a.c >> b.c; echo tail >> b.c; git add b.c; tick; git commit -qm copy; git blame -s b.c; git blame -s -C b.c; git blame -s -C -C b.c; git blame -s -C -C -C b.c; git blame -s -C40 -C b.c; git blame -p -C -C b.c

sed -i '1,5d' a.c; sed -n 1,5p b.c >> d/f; git commit -qam 'move over'; git blame -s -C d/f; git blame -s -C -C -C d/f

printf 'let first = one();\nlet second = two();\nreturn first + second;\n' > fmt; git add fmt; tick; git commit -qm code; printf 'let first = one ( ) ;\nlet second = two ( ) ;\n// a comment\nreturn first + second ;\n' > fmt; git commit -qam format; git blame -s fmt; git blame -s --ignore-rev HEAD fmt; git -c blame.markIgnoredLines=true -c blame.markUnblamableLines=true blame --ignore-rev HEAD fmt; git -c blame.markIgnoredLines=true -c blame.markUnblamableLines=true blame -p --ignore-rev HEAD fmt; git blame -w -s fmt

git rev-parse HEAD > revs; echo '# more' >> revs; git blame -s --ignore-revs-file=revs fmt; git blame -s --ignore-revs-file revs --ignore-revs-file= fmt; git -c blame.ignoreRevsFile=revs blame -s fmt; echo zzz > bad; git blame -s --ignore-revs-file bad fmt; git blame --ignore-revs-file nope fmt; git blame --ignore-rev nope fmt; cp revs .git-blame-ignore-revs; git blame -s fmt; git blame -s --no-ignore-revs-file fmt; rm revs bad .git-blame-ignore-revs

git blame --color-lines d/f; git blame --color-by-age -L1,2 d/f; git -c blame.coloring=repeatedLines -c color.blame.repeatedLines=red blame -L1,2 d/f; git -c blame.coloring=zz blame -L1,1 d/f; git -c color.blame.highlightRecent=blue,x blame --color-by-age -L1,1 d/f

git -c blame.showEmail=true blame -L1,1 d/f; git -c blame.showRoot=true blame -L1,1 d/f; git -c blame.blankBoundary=true blame -L1,1 d/f; git -c blame.date=short blame -L1,1 d/f

git blame --reverse HEAD~8..HEAD -s f; git blame --reverse HEAD~6 -s d/f; git blame --reverse HEAD~6..HEAD --first-parent -s d/f; git blame --reverse -s d/f

git checkout -qb side HEAD~3; sed -i 's/^2$/two/' d/f; tick; git commit -qam left; git checkout -q main; sed -i 's/^12$/twelve/' d/f; tick; git commit -qam right; tick; git merge -q side; git blame d/f; git blame --first-parent d/f; git blame -p d/f; git blame --incremental d/f

printf 'no newline' > nn; : > empty; printf 'a\r\nb\n' > "sp ace"; git add nn empty 'sp ace'; tick; git commit -qm files; git blame nn; git blame -p nn; git blame empty; git blame -L1,1 empty; git blame 'sp ace'; git blame d; git blame -p "sp ace" | tail -3

printf 'A Real Name <real@example.com> <author@example.com>\n' > .mailmap; git blame -L1,1 nn; git blame -e -L1,1 nn; git blame -p nn; rm .mailmap

git blame --progress -p nn; git blame --contents nn --reverse HEAD~1 -- nn; git blame --bogus nn 2>&1 | head -1; git blame --diff-algorithm=zz nn; git blame --minimal -s nn; git blame --diff-algorithm=histogram -s nn
