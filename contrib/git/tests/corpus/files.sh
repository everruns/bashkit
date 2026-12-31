git init -q . && commit one a && mkdir -p d/e && commit two d/b && commit three d/e/c && echo '*.o' >.gitignore && git add .gitignore && tick && git commit -qm ign

git mv a z

git status --short

git mv nope x

git mv z d

git mv d/b .

git status --short

git mv -v b b2

git mv -n b2 b3

git mv b2 d/z

git mv -f b2 d/z

git mv -k nope d

git mv d dd

git mv d/e d/e/f

git mv dd b9

git ls-files

echo u >u; git mv u v

git mv b9/e .

git ls-files

git mv

git mv a

git mv e b9 newdir

mkdir newdir; git mv e b9 newdir

git ls-files

git reset -q --hard; git clean -qfd; git rm a

git status --short

git reset -q --hard; git rm --cached a

git status --short

git reset -q; echo m >>a; git rm a

git rm -f a

git reset -q --hard; echo m >>a; git add a; git rm a

git rm --cached a

git reset -q --hard; git rm d

git rm -r d

ls

git reset -q --hard; git rm -n -r .

git rm -q 'd/*'

git reset -q --hard; git rm nope

git rm --ignore-unmatch nope

git rm

rm a; git rm a

git reset -q --hard; echo a | git rm --pathspec-from-file=-

git reset -q --hard; mkdir k; echo k >k/k; git add k; git rm -r k

git rm -rf k

ls

echo u >u; mkdir -p n/m; echo q >n/m/q; echo o >x.o; git clean

git clean -n

git clean -nd

git clean -ndx

git clean -ndX

git clean -f u

git clean -fd -e n

git clean -fdq

git clean -fdX

ls -A | grep -v ^.git$

git init -q sub

echo i >sub/i; git clean -fd

git clean -ffd

ls

mkdir emp; git clean -n

git clean -nd

git clean -fd emp

git config clean.requireForce false

echo u >u; git clean

ls

git clean --nope

echo 1 >n1; echo 2 >n2; mkdir s; echo 3 >s/n3; git add -n .

git add -v n1

git add nope; git add

git add --ignore-missing -n nope

git add -A s

git status --short

echo 4 >>a; rm d/b; git add -u

git status --short

git reset -q; git add --ignore-removal .

git status --short

git reset -q; git add -N n2

git status --short

git diff --stat

git add --chmod=+x a

git ls-files -s a

git add --chmod=x a

git reset -q --hard; echo x >x.o; git add x.o; git add .; git add -f x.o

git status --short

git add --refresh a

git add --renormalize a

git add -A -u

printf 'n1\0' >../p; git add --pathspec-from-file=../p --pathspec-file-nul

git add ':(exclude)a'

git add ':(nope)a'

git add ../../x; cd d; git add ..; git add -A :/

cd ..; git reset -q --hard; git clean -qfdx; echo 5 >>a; git restore a

cat a

echo 5 >>a; git add a; git restore --staged a

git status --short

git restore -s HEAD~1 -SW a

git restore nope

git restore

git restore --source=nope a

rm d/b; git restore .

ls d

git restore --source=HEAD~2 --staged d/e/c

git status --short

git restore --staged --worktree .

git restore -q --ignore-unmerged a

echo 6 >>a; git restore -p a </dev/null | head -3

git restore --no-overlay -s HEAD~3 .

git status --short

git reset -q --hard; echo 7 >>a; git reset

git add a; git reset HEAD a

git reset --soft HEAD~1

git status --short

git reset --mixed HEAD@{1}

git reset --hard HEAD~1

git reset --hard ORIG_HEAD

git reset --keep HEAD~1

echo 8 >>a; git reset --keep HEAD~1

git reset --merge HEAD

cat a

git reset nope

git reset -- nope

git reset --hard a

git reset --soft a

git reset -N HEAD~1

git reset -q HEAD~1 -- d; git status --short

git reset --hard main@{3}

git log --oneline -1

git reset --mixed -q

git reset HEAD~1 HEAD

git reset --hard HEAD:d

git reset --pathspec-from-file=../p

git reset --nope

git reflog -5

git archive HEAD | tar tf -

git archive --prefix=p/ HEAD d | tar tf -

git archive --format=tar HEAD:d | tar tf -

git archive -l

git archive --format=zip HEAD >../o.zip

head -c2 ../o.zip

echo; git archive -o ../o.tar.gz HEAD; gzip -dc ../o.tar.gz | tar tf -

git archive --format=nope HEAD

git archive nope

git archive HEAD nope

git archive -v HEAD 2>&1 >/dev/null

echo 'a export-ignore' >.gitattributes; git archive --worktree-attributes HEAD | tar tf -

git archive --add-file=a --add-virtual-file=virt:text HEAD d | tar tf -

git archive HEAD | git get-tar-commit-id 2>/dev/null

git archive

rm .gitattributes; git fsck | sort

git fsck --full --strict | sort

git fsck --root | sort

git fsck --tags | sort

git fsck --unreachable | sort | head -3

git fsck --dangling --no-reflogs | wc -l

git fsck --lost-found | wc -l

git fsck --connectivity-only | sort

git fsck HEAD | sort

git fsck nope | sort

git prune -n | wc -l

git prune -v --expire=now | wc -l

git gc -q

git gc --prune=now

git count-objects -v | grep -v size

git gc --auto

git repack

git repack -a -d

git repack -adfq

git repack -k -A -d

git count-objects

git prune-packed 2>/dev/null

git gc --aggressive -q

git fsck

ls .git/objects/pack | sed 's/.*\.//' | sort

git log --oneline | head -2

git pack-refs

git gc --nope

o=$(git rev-parse HEAD:a); echo broken | git hash-object -w --stdin >/dev/null

git repack -adkq

printf 'tree %s\nauthor x\ncommitter y\n\nm\n' "$(git rev-parse HEAD^{tree})" | git hash-object -t commit -w --stdin

printf 'tree %s\nauthor x\ncommitter y\n\nm\n' "$(git rev-parse HEAD^{tree})" | git hash-object -t commit -w --literally --stdin

git fsck

printf '100644 .git\0aaaaaaaaaaaaaaaaaaaa' | git hash-object -t tree -w --literally --stdin

git fsck 2>&1 | sort
