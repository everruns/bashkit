git init -q; commit base a; printf '%s\n' 1 2 3 4 5 6 7 8 9 10 > n; git add n; commit nums b; git branch start; sed -i 's/^5$/five/' n; git add n; commit 'Change five' c; commit 'Größe ändern, and a subject that is long enough to be folded somewhere in the header' d; printf '\0\1\2bin' > bin; git add bin; tick; git commit -qm $'Add a binary\n\nWith a body.\n\nReviewed-by: R <r@x.org>'; git mv a moved; chmod +x b; git add b; tick; git commit -qm 'Move and mode'; git log --oneline

git format-patch start; cat 000*

git format-patch -o out --cover-letter -v3 --signoff --to 'A <a@x>' --cc b@x --cc c@x --add-header 'X-Y: z' start..HEAD; cat out/v3-0000* out/v3-0001*

git format-patch --stdout -1 --no-signature -p; git format-patch --stdout -2 -k --zero-commit --no-stat | head -30

git format-patch --stdout -2 --from='Me <me@x.org>' --thread=deep --in-reply-to='<abc@x>' | sed 's/\.[0-9]*\.git\./.T.git./' | grep -a -E '^(From|Mess|In-R|Ref|	|Subj)'

git format-patch --stdout --attach=XX -1 HEAD~1; git format-patch --stdout --inline -1 HEAD~3 | head -40

git format-patch --stdout --base=start~1 --rfc -N -1 HEAD~3; git format-patch --numbered-files --suffix=.txt --start-number 7 -n -2; ls

git format-patch --name-only -1; git format-patch -n -k -1; git format-patch --subject-prefix=X -k -1; git format-patch nothere; git format-patch --base=HEAD -1

git format-patch --stdout start > /w/all.mbox; git log --pretty=email -2; git log --pretty=email --stat -1; git log -p | git patch-id --stable; git log -p -3 | git patch-id

git checkout -q -b target start; git am /w/all.mbox; git log --format='%h %an <%ae> %ad %s%n%b' ; git reflog -3

git reset -q --hard start; sed -i 's/^5$/FIVE/' n; git add n; commit mine m; git am /w/all.mbox; git status; ls .git/rebase-apply

git am --show-current-patch=diff; git am; git am --continue; echo $?

git am --skip; git log --oneline; git status -s

git reset -q --hard start; git am -3 /w/all.mbox; sed -i 's/^4$/four/' n; git commit -qam four; git log --oneline -3

git reset -q --hard start; sed -i 's/^5$/FIVE/' n; git add n; commit mine m; git am -3 /w/all.mbox; git diff; git status -s

sed -i -e '/^[<=>|]/d' -e /FIVE/d n; git add n; git am --resolved; git log --oneline; cat n

git reset -q --hard start; echo dirty >> n; git am /w/all.mbox; git am --abort; git status -s; git checkout n; git am -s -m /w/all.mbox > /dev/null; git log -2

git reset -q --hard start; echo other > d; git add d; commit d2 e; git am /w/all.mbox; git am --abort; git log --oneline -1; git status -s; git am --abort; git am --quit; echo $?

printf 'From x Mon Sep 17 00:00:00 2001\nFrom: E <e@x>\nSubject: no patch here\nDate: Mon, 1 Jan 2024 00:00:00 +0000\n\njust text\n' > e.mbox; git am e.mbox; git am --allow-empty; git log -1 --stat; git am --empty=drop e.mbox; git am --empty=keep e.mbox; git log --oneline -2

echo garbage > g; git am g; echo $?; git am nofile; : > empty; git am empty; echo $?; git am -i e.mbox

printf 'title\n\nFrom: S <s@x>\nDate: Mon, 1 Jan 2024 00:00:00 +0000\n\nbody\n---\n\ndiff --git a/st b/st\nnew file mode 100644\n--- /dev/null\n+++ b/st\n@@ -0,0 +1 @@\n+st\n' > st.patch; git am st.patch; printf '# HG changeset patch\n# User H <h@x>\n# Date 1700000000 -7200\n# Node ID 123\nhg title\n\nhg body\n\ndiff --git a/hg b/hg\nnew file mode 100644\n--- /dev/null\n+++ b/hg\n@@ -0,0 +1 @@\n+hg\n' > h.patch; git am h.patch; git log -2 -p

git checkout -q -f main; git reset -q --hard; git diff start > /w/p; git diff --binary start > /w/pb; git checkout -q -b ap start; git apply --stat /w/p; git apply --numstat /w/pb; git apply --summary /w/p; git apply --check /w/pb; echo $?; git apply /w/p; echo $?; git status -s

git apply --index /w/pb; git status -s; git apply -R --index /w/pb; git status -s; git apply --cached /w/pb; git status -s; git reset -q --hard

sed -i 's/^5$/FIVE/' n; git apply /w/pb; git apply -v --reject /w/pb; cat n.rej; git status -s; git clean -fdq; git checkout -q .

sed -i 's/^5$/FIVE/' n; git add n; git apply -3 /w/pb; git status -s; cat n; git reset -q --hard

printf 'diff --git a/w b/w\nnew file mode 100644\n--- /dev/null\n+++ b/w\n@@ -0,0 +1,3 @@\n+a \n+ \tb\n+c\n' > /w/ws; git apply /w/ws; rm w; git apply --whitespace=fix /w/ws; cat -A w; rm w; git apply --whitespace=error /w/ws; echo $?; git apply --whitespace=nowarn --directory=sub /w/ws; ls sub

printf 'garbage\n' | git apply; printf -- '--- a/n\n+++ b/n\n@@ -4,3 +4,3 @@\n 4\n-5\n+V\n 6\n' > /w/t; sed -i 1i0 n; git apply -v /w/t; cat n; git apply -R -p1 < /w/t; git apply -C1 --include='x*' /w/t; git diff --stat; printf -- '--- a/n\n+++ b/n\n@@ -4,3 +4,3 @@\n 4\n-5\n+V\n' | git apply; printf -- '--- a/../x\n+++ b/../x\n@@ -1 +1 @@\n-a\n+b\n' | git apply; printf -- '--- a/.git/config\n+++ b/.git/config\n@@ -0,0 +1 @@\n+b\n' | git apply

git -C /w apply --stat /w/p; mkdir -p /w/plain/d; cd /w/plain; printf '5\n' > n; printf -- '--- a/n\n+++ b/n\n@@ -1 +1 @@\n-5\n+6\n' | git apply; cat n; git apply --index /w/p; cd /w/r

git format-patch --stdout start..main > /w/all.mbox; mkdir /w/split; git mailsplit -o/w/split /w/all.mbox; ls /w/split; git mailinfo /w/m1 /w/m2 < /w/split/0003; cat /w/m1; git mailinfo -k msg patch < /w/split/0002; cat msg; head -3 patch
