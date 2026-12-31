git init -q . && git config maintenance.auto false && mkdir -p src/deep/er docs && printf 'int main() {\n\treturn foo(1);\n}\n\nstatic int foo(int x)\n{\n\tint y = x + 1;\n\treturn y;\n}\n\nvoid bar(void)\n{\n\tfoo(2);\n}\n' >src/a.c && printf 'foo bar\nbar only\nfoo only\nneither\nFOO BAR\na.b\na+b\n[x]\nword wordy sword\n' >t && printf 'bin\0foo\n' >b.bin && echo 'foo deep' >src/deep/d && echo 'foo deeper' >src/deep/er/e && echo 'docs foo' >docs/x.md && printf 'last foo' >noeol && git add . && git commit -qm one; echo 'foo new' >>docs/x.md; echo 'foo un' >un; echo '*.ign' >.gitignore; echo 'foo ign' >x.ign

git grep foo; git grep -n foo t; git grep -c foo; git grep -l foo; git grep -L foo; git grep --files-without-match foo -- t noeol .gitignore; git grep -h foo; git grep -H foo t; git grep -q foo; echo "$?"; git grep -q nothere; echo "$?"; git grep nothere; echo "$?"

git grep -e foo --and -e bar; git grep -e foo --or -e bar -- t; git grep -e foo --and --not -e bar -- t; git grep --not -e foo -- t; git grep -e foo --and '(' -e bar --or -e only ')' -- t; git grep '(' -e foo ')' -- t; git grep --all-match -e foo -e neither; git grep --all-match -e foo -e nope; git grep -e foo -e neither -- t; git grep --not --not -e foo -- t

git grep '(' -e foo; git grep -e foo --and; git grep --and -e foo; git grep -e foo ')'; git grep -e; git grep; git grep -ie; git grep -f nope; git grep --nope foo; git grep -E '('; git grep -E 'a{2,1}'

printf 'foo bar\nneither\n' >/w/pats; git grep -f /w/pats; printf 'only\n' | git grep -f - -- t; git grep -f /w/pats -e only -- t; git grep -ne only -- t; git grep -nie foo -- t; git grep -ive foo -- t; git grep -win -e word -- t

git grep -i foo -- t; git grep -w word -- t; git grep -v foo -- t; git grep -F a.b; git grep a.b; git grep -F '[x]'; git grep '\[x\]'; git grep -E 'a\+b|only'; git grep -G 'a\+b'; git grep 'a+b'; git grep -E '^(foo|bar) '; git -c grep.patternType=extended grep 'only|neither'; git -c grep.patternType=fixed grep a.b; git -c grep.extendedRegexp=true grep 'only|neither'; git -c grep.patternType=basic -c grep.extendedRegexp=true grep 'only|neither'; git -c grep.patternType=nope grep foo

git grep -o foo; git grep -on 'fo*' -- t; git grep --column foo -- t; git grep -n --column -o bar -- t; git grep --column -v foo -- t; git -c grep.lineNumber=true grep foo -- t; git -c grep.column=true grep foo -- t; git -c grep.lineNumber=true grep --no-line-number foo -- t; git -c grep.fullName=true grep foo -- src

git grep -A1 only -- t; git grep -B1 neither -- t; git grep -C1 -n only; git grep -1 only -- t; git grep -A1 -B2 --break --heading -n foo; git grep --heading foo; git grep --break foo; git grep -C1 --break only; git grep -A nope foo; git grep -m1 foo; git grep -m 1 -A1 foo -- t; git grep --max-count=0 foo; git grep -m -1 foo -- t

git grep -p 'y = ' ; git grep -p -n 'return'; git grep -W 'y = '; git grep -W -n foo -- src/a.c; git grep -W --break --heading foo -- src; git grep -p -C1 'foo(2)'; echo '*.c diff=cpp' >.gitattributes; git grep -p 'foo(2)'; git grep -W 'foo(2)'; rm .gitattributes

git grep foo b.bin; git grep -a foo -- b.bin; git grep -I foo; git grep -c foo -- b.bin; git grep --text -c foo -- b.bin; git grep -o foo -- b.bin; git grep -A1 bin -- b.bin t; git grep --break bin; echo '*.bin diff' >.gitattributes; git grep foo -- b.bin; echo 't -diff' >.gitattributes; git grep foo -- t; rm .gitattributes

git grep -z foo; git grep -lz foo; git grep -cz foo; git grep -zn foo -- t; git grep --null -L foo; git grep --color=always foo -- t; git grep --color=always -n -A1 foo -- t src; git grep --color=always --heading -c foo; git grep --color=always -v foo -- t; git grep --color=never foo -- t; git -c color.grep.match=blue -c color.ui=always grep foo -- t; git grep --color=always -p 'y ='; git grep --color=always -o --column foo -- t

git grep --cached foo -- docs; git grep foo HEAD; git grep foo HEAD -- docs; git grep foo HEAD:src; git grep foo HEAD:t; git grep -c foo HEAD HEAD~0; git grep -l foo HEAD^{tree}; git grep --untracked foo; git grep --untracked --no-exclude-standard foo; git grep --no-index foo; git grep --no-index --exclude-standard foo; git grep --no-index foo -- docs un; git grep --cached foo HEAD; git grep --untracked --cached foo; git grep foo nope; git grep foo -- nope; git grep foo HEAD nope; git grep foo un; git grep --untracked foo un nope; git grep foo $(git hash-object t)

git grep --max-depth 0 foo; git grep --max-depth=1 foo; git grep --max-depth 0 foo -- src; git grep --max-depth 1 foo -- src docs; git grep --max-depth -1 foo; git grep -r foo -- src; git grep --no-recursive foo; git grep --no-recursive foo -- src; git grep --max-depth 0 foo HEAD; git grep --max-depth 0 foo HEAD:src; git grep --max-depth 0 foo -- 'src/*'

cd src; git grep foo; git grep --full-name foo; git grep foo -- ..; git grep foo -- ../t deep; git grep foo HEAD; git grep --full-name foo HEAD; git grep foo HEAD:src; git grep -l foo ':/docs'; git grep --no-index foo; git grep --no-index foo ..; cd ..

rm t; git grep foo; git update-index --assume-unchanged docs/x.md; git grep foo docs; git update-index --no-assume-unchanged docs/x.md; git update-index --skip-worktree noeol; rm noeol; git grep foo; git checkout -q t; git update-index --no-skip-worktree noeol; git checkout -q noeol; echo i >int; git add -N int; git grep -n i -- int; git grep --cached i -- int; git rm -q --cached int; rm int

cd ..; mkdir plain; cd plain; echo foo >x; mkdir d; echo foo >d/y; git grep foo; git grep --no-index foo; git grep --no-index -c foo .; git grep --no-index foo x nope; git grep --no-index foo ../r/t; git -c grep.fallbackToNoIndex=true grep foo; git -c grep.fallbackToNoIndex=false grep foo; git grep --no-index --cached foo; git grep --no-index --untracked foo; git grep --no-index foo HEAD; git grep --no-index --max-depth 0 foo; git grep --no-index -n zzz; echo "$?"; cd ../r
