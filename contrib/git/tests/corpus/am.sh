git init -q . && git config maintenance.auto false && commit one a "$(seq 1 9)" && commit two b && git tag t && git checkout -q -b w && commit three c && commit four d && git format-patch -o ../out -q t && git checkout -q main; ls ../out

for f in 0 b t true false x; do git reset -q --hard t; git am -q --no-keep --quoted-cr=$f ../out/0001*; done; git log --oneline -1

git reset -q --hard t; git am ../out; git log --format='%an %ad %cn %s' -3

git reset -q --hard t; git am -k ../out/0001*; git log -1 --format=%s; git reset -q --hard t; git am --keep-non-patch ../out/0001*; git log -1 --format=%s; git am --abort

git reset -q --hard t; git am -s -m ../out/0001*; git log -1 --format=%B; git -c am.messageid=true am ../out/0002*; git log -1 --format=%B

git reset -q --hard t; git am --committer-date-is-author-date ../out/0001*; git log -1 --format='%ad|%cd'; git clone -q . ../ig; git -C ../ig am --ignore-date ../out/0002* | cat; git am -q ../out/0002*

git reset -q --hard t; echo other >c; git add c; git commit -qm other; git am ../out; git status; git am --show-current-patch | head -5; git am --show-current-patch=diff; git am --show-current-patch=nope; git am --continue; git am --skip; git log --oneline

git reset -q --hard t; echo other >c; git add c; git commit -qm other; git am -3 ../out; git status -s; cat c; git am --continue; git am ../out; git am -i ../out; echo mine >c; git add c; git am --resolved; git log --oneline

git reset -q --hard t; echo other >c; git add c; git commit -qm other; git am ../out; git am --retry; echo x >d; git am --abort; git log --oneline -1; git status -s; rm -f d; git am --abort; git am --quit; git am --skip

git reset -q --hard t; echo other >c; git add c; git commit -qm other; git am ../out; git commit -q --allow-empty -m moved; git am --abort; git log --oneline -1; git am ../out; git am --quit; git log --oneline -1; ls .git/rebase-apply

git reset -q --hard t; echo dirty >a; git add a; git am ../out/0001*; git reset -q --hard; echo dirty >a; git am ../out/0001*; git status -s; git checkout -q a

git reset -q --hard t; git am --quiet ../out/0001* ../out/0001*; git status -s; git am --abort; git am -3 ../out/0001* ../out/0001*; git log --oneline

git reset -q --hard t; printf 'From: A <a@b>\nSubject: [PATCH] nothing\nDate: Thu, 1 Jan 2015 00:00:00 +0000\n\nbody\n' >../nothing; git am ../nothing; git status; git am --allow-empty; git log -1 --format='%s|%b|%an'; for e in drop keep stop bogus; do git am --empty=$e ../nothing; done; git am --abort; git log --oneline

git reset -q --hard t; git log -p --format='From: %an <%ae>%nDate: %ad%nSubject: %s%n%n%b' -1 w >../m1; git am ../m1; git log -1 --format='%an %ad %s'

git reset -q --hard t; git am ../nope; git am /dev/null; printf 'junk\n' >../junk; git am ../junk; git am --patch-format=mbox ../junk; git am --patch-format=nope ../junk; git status -s

git reset -q --hard t; printf 'My title\n\nAuthor: Bob <bob@x>\nDate: 2020-01-01 10:00:00 +0100\n\nmore\n---\n c | 1 +\n\ndiff --git a/c b/c\nnew file mode 100644\n--- /dev/null\n+++ b/c\n@@ -0,0 +1 @@\n+c\n' >../st; git am --patch-format=stgit ../st; git log -1 --format='%an %ae %ad%n%B'

git reset -q --hard t; printf '# This series\nst\n' >../series; git am --patch-format=stgit-series ../series; git log -1 --format='%an%n%B'; git am --patch-format=stgit-series ../series ../st

git reset -q --hard t; printf '# HG changeset patch\n# User Carl <carl@x>\n# Date 1500000000 -3600\n# Node ID abc\n# Parent  def\nHg title\n\nbody\n\ndiff --git a/c b/c\nnew file mode 100644\n--- /dev/null\n+++ b/c\n@@ -0,0 +1,1 @@\n+c\n' >../hg; git am ../hg; git log -1 --format='%an %ad%n%B'; git reset -q --hard t; git am --patch-format=hg ../hg; git log -1 --format=%s

git reset -q --hard t; cat ../out/* | git am; git log --oneline -2; git reset -q --hard t; git am - <../out/0001*; git log --oneline -1

git reset -q --hard t; mkdir -p ../md/cur ../md/new ../md/tmp; cp ../out/0001* ../md/cur/10.x; cp ../out/0002* ../md/new/9.y; cp ../out/0002* ../md/cur/11.z; rm ../md/new/9.y; git am ../md; git log --oneline -3

git reset -q --hard t; sed '1,8s/$/\r/' ../out/0001* >../cr; git am ../cr; git log --oneline -1; git reset -q --hard t; git am --keep-cr ../cr; git am --abort; git am --no-keep-cr ../cr; git log --oneline -1

git reset -q --hard t; sed 's/^Subject:.*/Subject: [PATCH] =?UTF-8?q?caf=C3=A9_au?= =?UTF-8?q?_lait?=/' ../out/0001* >../enc; git am ../enc; git log -1 --format=%s; sed 's/^From: .*/From: "O, Q" <o@q> (note)/' ../out/0002* >../who; git am ../who; git log -1 --format='%an|%ae'

git reset -q --hard t; printf 'From: L <l@l>\nSubject: [PATCH] iso\nDate: Thu, 1 Jan 2015 00:00:00 +0000\nContent-Type: text/plain; charset=ISO-8859-1\nContent-Transfer-Encoding: 8bit\n\ncaf\351\n---\ndiff --git a/c b/c\nnew file mode 100644\n--- /dev/null\n+++ b/c\n@@ -0,0 +1 @@\n+c\n' >../iso; git am ../iso; git log -1 --format=%B; git am --no-utf8 ../out/0002*

git reset -q --hard t; printf 'From: L <l@l>\nSubject: [PATCH] mime\nDate: Thu, 1 Jan 2015 00:00:00 +0000\nMIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: base64\n\n' >../b64; printf 'body line\n---\ndiff --git a/c b/c\nnew file mode 100644\n--- /dev/null\n+++ b/c\n@@ -0,0 +1 @@\n+c\n' | base64 >>../b64; git am ../b64; git log -1 --format=%B; cat c

git reset -q --hard t; sed 's/^three$/three/;s/^---$/note\n-- >8 --\nSubject: cut title\n\nkept\n---/' ../out/0001* >../sc; git am --scissors ../sc; git log -1 --format=%B; git reset -q --hard t; git am --no-scissors ../sc; git log -1 --format=%B; git -c mailinfo.scissors=true am --abort

git reset -q --hard t; git am --directory=sub ../out/0001*; git ls-files; git am -p2 ../out/0002*; git am --abort; git am --include='z*' ../out/0002*; git status -s; git am --abort; git am -C1 --whitespace=nowarn --reject ../out/0002*; git log --oneline -1

git reset -q --hard t; mkdir -p .git/hooks; printf '#!/bin/sh\necho msg hook\nsed -i "1s/^/hooked /" "$1"\n' >.git/hooks/applypatch-msg; printf '#!/bin/sh\necho pre hook\n' >.git/hooks/pre-applypatch; printf '#!/bin/sh\necho post hook\n' >.git/hooks/post-applypatch; chmod +x .git/hooks/*; git am ../out/0001*; git log -1 --format=%s; git am -n ../out/0002*; git log -1 --format=%s

git reset -q --hard t; printf '#!/bin/sh\nexit 1\n' >.git/hooks/pre-applypatch; git am ../out/0001*; git status -s; git am --abort; printf '#!/bin/sh\nexit 1\n' >.git/hooks/applypatch-msg; git am ../out/0001*; git am --abort; rm -f .git/hooks/applypatch-msg .git/hooks/pre-applypatch .git/hooks/post-applypatch

git reset -q --hard t; printf 'y\n' | git am -i ../out/0001*; printf 'n\na\n' | git am -i ../out; git log --oneline -3

git reset -q --hard t; printf 'v\ny\n' | git am -i ../out/0001*; printf 'e\ny\n' | GIT_EDITOR='sed -i 1s/four/edited/' git am -i ../out/0002*; git log --oneline -3

git checkout -q --orphan fresh; git rm -qrf .; git am ../out/0001*; git log --oneline; git status -s

git checkout -q main; git reset -q --hard t; sed '/^From: /d' ../out/0001* >../nofrom; git am ../nofrom; git am --abort; sed 's/^Date: .*/Date: nonsense/' ../out/0001* >../nodate; git am ../nodate; git am --abort; sed '/^Subject/d' ../out/0001* >../nosub; git am ../nosub; git log -1 --format='[%s]'

git reset -q --hard t; git mailinfo m p <../out/0001*; cat m p; git mailinfo -k m p <../out/0001*; git mailinfo -b m p <../out/0001*; git mailinfo -m m p <../out/0001*; cat m; git mailinfo m; git mailinfo --scissors m p <../sc; cat m; git mailinfo -n m p <../iso | tail -3; git mailinfo --encoding=ISO-8859-1 m p <../out/0001* | head -2; git mailinfo --quoted-cr=strip m p <../cr | head -3; git mailinfo --quoted-cr=zz m p <../cr

rm -f m p; cat ../out/* >../box; mkdir ../sp; git mailsplit -o../sp ../box; ls ../sp; git mailsplit -d2 -o../sp ../box; ls ../sp; git mailsplit -f7 -d3 -o../sp <../box; ls ../sp; rm -r ../sp; mkdir ../sp; git mailsplit -o../sp ../md; ls ../sp; git mailsplit -o../sp ../md; rm -r ../sp; mkdir ../sp; git mailsplit -o../sp ../nope; git mailsplit -o../sp ../junk; git mailsplit -b -o../sp ../junk; git mailsplit -f1 -o../sp --keep-cr ../cr; git mailsplit -f2 --mboxrd -o../sp ../box; ls ../sp; mkdir ../sq; git mailsplit ../box ../sq; ls ../sq; git mailsplit; git mailsplit -dx -o../sp ../box; git mailsplit -o../sp /dev/null
