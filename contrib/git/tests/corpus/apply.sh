git init -q . && git config maintenance.auto false && seq 1 30 >a && seq 1 5 >b && printf 'x\0y' >bin && mkdir d && echo in >d/f && git add -A && git commit -qm one && git tag base

printf -- '--- a/a\n+++ b/a\n@@ -1,3 +1,4 @@\n 1\n+one\n 2\n 3\n' >p1; git apply p1 && git diff --stat && git checkout -q a

printf -- '--- a\n+++ a\n@@ -1,3 +1,4 @@\n 1\n+one\n 2\n 3\n' >p0; git apply p0; git apply -p0 p0 && git diff --stat && git checkout -q a

printf -- 'diff -u a a\n--- /dev/null\t2023-01-01\n+++ new\t2023-01-02 10:00:00\n@@ -0,0 +1,2 @@\n+n1\n+n2\n' >pn; git apply -p0 pn && cat new; git apply -p0 -R pn; ls

printf -- '--- b/b\n+++ /dev/null\n@@ -1,5 +0,0 @@\n-1\n-2\n-3\n-4\n-5\n' >pd; git apply --stat --summary --apply pd; ls; git checkout -q b

printf -- '--- old/a\t1970-01-01 00:00:00 +0000\n+++ new/zz\t2023-01-01\n@@ -0,0 +1 @@\n+z\n' >pe; git apply pe; cat zz; rm -f zz

printf 'garbage\n' >g; git apply g; git apply --allow-empty g; : >empty; git apply empty; git apply --allow-empty empty

printf -- '@@ -1,3 +1,4 @@\n 1\n+one\n 2\n 3\n' >nohead; git apply nohead

printf 'diff --git a/a b/a\nindex 123..456\n' >nohunk; git apply nohunk

printf 'diff --git a/a b/a\n--- a/a\n+++ b/a\n' >nohunk; git apply nohunk

printf 'diff --git a/a b/c\n--- a/b\n+++ b/c\n@@ -1 +1 @@\n-1\n+2\n' >pbad; git apply pbad

printf 'diff --git a/a b/a\nnew file mode 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-1\n+2\n' >pbad; git apply pbad

printf 'diff --git a/a b/a\ndeleted file mode 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-1\n+2\n' >pbad; git apply pbad

printf 'diff --git a/a b/a\nold mode 1006xx\n' >pbad; git apply pbad

printf 'diff --git a/a b/a\nold mode 100644\nnew mode 100755\n' >pm; git apply --index pm && git ls-files -s a && git apply --index -R pm && git ls-files -s a

printf 'diff --git a/a b/a\nold mode 100755\nnew mode 100644\n' >pm2; git apply pm2; git diff

printf 'diff --git a/d/f b/d/g\nsimilarity index 100%%\nrename from d/f\nrename to d/g\n' >pr; git apply --index pr && git status -s && git apply --index -R pr && git status -s -uno

printf 'diff --git a/d/f b/e/g\nsimilarity index 100%%\ncopy from d/f\ncopy to e/g\n' >pc; git apply --stat --summary --numstat pc; git apply --index pc && git status -s -uno; git reset -q --hard

printf 'diff --git a/d/f b/d/g\nsimilarity index 1xx\nrename from d/f\nrename to d/g\n' >pbad; git apply pbad; git reset -q --hard

printf 'diff --git a/d/f b/d/g\nrename from d/f\nrename to d/other\n' >pbad; git apply pbad

printf 'diff --git a/a\n--- a/a\n' >pbad; git apply pbad

git reset -q --hard; rm -f d/g; printf 'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,3 +1,4 @@\n 1\n+one\n 2\n' >short; git apply short

printf 'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,3 +1,4 @@\n 1\n+one\n 2\nxx\n' >short; git apply short

printf 'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,9 +1,9 @@\n 1\n+one\n 2\n 3\n' >rec; git apply rec; git apply --recount rec && git diff --stat; git checkout -q a

printf 'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,9 +1,9 @@\n 1\n+one\n 2\n 3\njunk\n' >rec; git apply --recount rec; git diff --stat; git checkout -q a

printf -- '--- a/a\n+++ b/a\n@@ -5,4 +5,5 @@\n 15\n 16\n+here\n 17\n 18\n' >off; git apply -v off && git diff; git checkout -q a

printf -- '--- a/a\n+++ b/a\n@@ -15,5 +15,6 @@\n xx\n 16\n+here\n 17\n 18\n yy\n' >fz; git apply fz; git apply -v -C1 fz && git diff; git checkout -q a

printf -- '--- a/a\n+++ b/a\n@@ -15,4 +15,4 @@\n 15\n-16\n+here\n 17\n 18\n@@ -20,3 +20,3 @@\n 20\n-xx\n+yy\n 22\n' >rj; git apply --reject rj; cat a.rej; git diff --stat; rm -f a.rej; git checkout -q a

git apply --reject --3way rj; git apply --cached --index rj; git apply --cached rj; git apply -v --reject off

git reset -q --hard; git apply --include='b*' p1 -v; git diff --stat; git apply --exclude=a p1; git diff --stat; git apply --exclude='z*' --include='a' p1; git diff --stat; git checkout -q a

git apply --directory=sub/dir pn -p0 && find sub && rm -r sub

(cd d; git apply ../p1; git apply --stat ../p1; git diff --stat; printf -- '--- a/d/f\n+++ b/d/f\n@@ -1 +1 @@\n-in\n+out\n' | git apply - && cat f; git checkout -q f)

printf -- '--- a/b\n+++ b/b\n@@ -1,3 +1,4 @@\n 1\n+tail  \n 2\n 3\n' >ws; git apply ws; git checkout -q b; for w in nowarn warn fix strip error error-all bogus; do echo "== $w"; git apply --whitespace=$w ws; cat -A b | head -2; git checkout -q b; done

printf -- '--- a/b\n+++ b/b\n@@ -3,3 +3,6 @@\n 3\n 4\n 5\n+\n+\n+\n' >eof; git apply eof; git checkout -q b; git apply --whitespace=fix eof; cat -A b; git checkout -q b; git apply --whitespace=error eof

printf -- '--- a/b\n+++ b/b\n@@ -1,2 +1,9 @@\n 1\n+a \n+b \n+c \n+d \n+e \n+f \n+g \n 2\n' >many; git apply many; git checkout -q b; git apply --whitespace=error-all many; git apply --whitespace=error many; git -c apply.whitespace=fix apply many; cat -A b; git checkout -q b

printf 'one two\nthree\n' >s; git add s; git commit -qm s; printf -- '--- a/s\n+++ b/s\n@@ -1,2 +1,3 @@\n one   two\n+mid\n three\n' >sp; git apply sp; git apply --ignore-space-change sp && cat s; git checkout -q s; git apply --ignore-whitespace sp && cat s; git checkout -q s; git -c apply.ignorewhitespace=change apply sp && git diff --stat; git checkout -q s

printf 'a' >nl; git add nl; git commit -qm nl; printf 'b' >nl; git diff >nlp; cat nlp; git checkout -q nl; git apply nlp; cat nl; git checkout -q nl; printf 'a\n' >nl; git apply nlp; git apply --inaccurate-eof nlp; git checkout -q nl

printf 'x\0z' >bin; git diff --binary >bp; git diff >bq; git checkout -q bin; git apply bp && git diff --stat; git apply -R bp && git status -s -uno; git apply bq; git apply --stat bp; git apply --numstat bp; git apply --binary bp; git checkout -q bin

sed 's/^z.*/zcmV-/' bp >bbad; git apply bbad; echo q >bin; git apply bp; git checkout -q bin; sed -n 1,5p bp >bcut; git apply bcut

seq 1 400 | tr '\n' '\0' >big; git add big; git commit -qm big; (cat big; echo more) >t && mv t big; git diff --binary >dl; git checkout -q big; git apply dl && git diff --stat; git apply -R dl && git status -s -uno; rm -f dl

git checkout -qb three base; sed -i 's/^5$/five/' a; git commit -qam five; git diff base HEAD >p5; git checkout -q base; sed -i 's/^4$/four/;s/^6$/six/' a; git commit -qam 46; git apply p5; git apply -3 p5; git status -s -uno; cat a | head -14; git reset -q --hard

for f in ours theirs union; do git apply -3 --$f p5; sed -n 3,8p a; git reset -q --hard; done; git apply --ours p5; git apply -3 --cached p5; git ls-files -u; git reset -q --hard

git checkout -q base; seq 1 20 >fresh; git add fresh; git diff --cached >pf; git reset -q --hard; seq 2 21 >fresh; git add fresh; git apply -3 pf; git status -s -uno; git rm -qf fresh

git checkout -q base; echo zz >other; git add other; git diff --cached >po; git apply po; git apply --index po; git rm -q --cached other; git apply --index po; git apply -N po; rm other; git apply -N po; git status -s -uno; git reset -q --hard; rm -f other

echo dirty >>a; git apply --index p1; git apply --check p1; echo $?; git apply --check p5; echo $?; git checkout -q a; git apply --index p1 && git status -s -uno; git reset -q --hard

git apply --numstat p1 p5; git apply --numstat -z p1 | tr '\0' '@'; echo; git apply --summary pr pc pd pm; git apply --stat --no-add p1; git apply --no-add p1; git diff --stat; git checkout -q a

cat p1 | git apply; git diff --stat; git checkout -q a; git apply nope; git apply p1 nope; git diff --stat; git apply -C x p1; git apply -p x p1

git apply --build-fake-ancestor=fake p5 && GIT_INDEX_FILE=fake git ls-files -s; rm -f fake; git apply --build-fake-ancestor=fake p1; ls fake

ln -s d lnk; git add lnk; git commit -qm lnk; printf -- '--- /dev/null\n+++ b/lnk/new\n@@ -0,0 +1 @@\n+n\n' >pl; git apply pl; git apply --index pl; printf 'diff --git a/lnk b/lnk\ndeleted file mode 120000\n--- a/lnk\n+++ /dev/null\n@@ -1 +0,0 @@\n-d\n\\ No newline at end of file\n' >pk; git apply --index pk && git status -s -uno; git apply --index -R pk; git status -s -uno; git reset -q --hard

printf -- '--- /dev/null\n+++ b/../out\n@@ -0,0 +1 @@\n+n\n' >pu; git apply pu; git apply --unsafe-paths pu; printf -- '--- /dev/null\n+++ b/.git/x\n@@ -0,0 +1 @@\n+n\n' >pu; git apply pu

printf 'diff --git "a/q\\tx" "b/q\\tx"\nnew file mode 100644\n--- /dev/null\n+++ "b/q\\tx"\n@@ -0,0 +1 @@\n+n\n' >pq; git apply --stat pq; git apply --numstat pq

git apply -z --stat p1; git apply --unidiff-zero p1; git checkout -q a; git diff -U0 base three -- a >u0; git apply u0; git apply --unidiff-zero u0; git diff --stat; git checkout -q a

cat p1 p5 >two; git apply -v two; git diff --stat; git apply -R -v two; git status -s -uno; cat p1 p1 >dup; git apply dup; git apply -R p1

printf 'diff --git a/e1 b/e1\nnew file mode 100644\nindex 0000000..e69de29\n' >e1; git apply e1 && ls e1 && git apply --check e1; git apply -R e1; ls e1; git apply --index e1; git status -s -uno

printf 'diff --git a/m b/m\nnew file mode 160000\nindex 0000000..30d9b65\n--- /dev/null\n+++ b/m\n@@ -0,0 +1 @@\n+Subproject commit 30d9b65882d4b6ef6f785531b79411b481d02a94\n' >sm; git apply --index sm; git ls-files -s m; git apply --cached -R sm; git ls-files -s m

cd ..; mkdir plain; cd plain; printf 'x\n' >f; printf -- '--- a/f\n+++ b/f\n@@ -1 +1 @@\n-x\n+y\n' >p; GIT_CEILING_DIRECTORIES=/w git apply p && cat f; GIT_CEILING_DIRECTORIES=/w git apply --index p; GIT_CEILING_DIRECTORIES=/w git apply --cached p; GIT_CEILING_DIRECTORIES=/w git apply -3 p; cd ../r

printf -- '--- a/a\n+++ b/a\n@@ -1,2 +1,1 @@\n 1\n-2\n' >rm2; git apply rm2; git diff --shortstat; git checkout -q a; printf -- '--- a/b\n+++ b/b\n@@ -1,5 +0,0 @@\n-1\n-2\n-3\n-4\n-5\n' >emp; git apply emp; ls -l b | wc -l; git checkout -q b; printf -- 'diff --git a/b b/b\ndeleted file mode 100644\n--- a/b\n+++ /dev/null\n@@ -1,4 +0,0 @@\n-1\n-2\n-3\n-4\n' >left; git apply left; git status -s -uno
