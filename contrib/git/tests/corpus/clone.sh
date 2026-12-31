# clone, from repositories next to ours.
git init -q ../up; cd ../up; mkdir d; commit one a; commit two d/b; git branch topic HEAD~1; git tag -a -m 'version 1' v1.0; git checkout -q -b fix/deep; commit three c; git tag light; git checkout -q main; cd ..

git clone up r; cd r; git status; git branch -a -vv; cat .git/config; cat .git/packed-refs; git reflog; cat .git/logs/refs/remotes/origin/HEAD | cut -d' ' -f1-4,7-

git fsck; git log --oneline --all; ls -A . d; git tag

git clone nowhere; git clone ../up ../r; git clone 'x y'

mkdir ../c; cd ../c; git clone ../up; cd up; git clone . ../self; cd ..; cat self/.git/config

git clone --bare ../up; cat up.git/config up.git/packed-refs up.git/HEAD

git clone --mirror ../up m.git; cat m.git/config; git -C m.git for-each-ref

git clone -b topic ../up t1; git -C t1 status -sb; git -C t1 reflog; git clone -q -b v1.0 ../up t2; git -C t2 status; git clone -b nope ../up t3; ls -d t3

git clone --single-branch ../up t4; git -C t4 for-each-ref; git -C t4 config remote.origin.fetch; git clone -q --single-branch -b fix/deep ../up t5; git -C t5 for-each-ref; git -C t5 config --get-all remote.origin.fetch

git clone -q --no-tags -o other ../up t6; cat t6/.git/config; git -C t6 for-each-ref; git clone -o 'a b' ../up t7

git clone -n ../up t7; git -C t7 status -s; git clone -q --depth 1 ../up t8; git -C t8 log --oneline

git clone --depth 1 file:///w/up t9; git -C t9 log --oneline --all; cat t9/.git/shallow t9/.git/config; git -C t9 fsck; git clone --depth 1 --no-single-branch file:///w/up t10; git -C t10 log --oneline --all; git -C t10 for-each-ref

git clone t9 t11; sort -u t11/.git/shallow; git -C t11 log --oneline; git clone --reject-shallow t9 t12; git clone --depth 0 ../up t12; git clone --depth x ../up t12

git -C t9 fetch --unshallow; git -C t9 log --oneline | wc -l

git clone -s /w/up t13; cat t13/.git/objects/info/alternates; git -C t13 log --oneline -1; find t13/.git/objects -type f; git clone t13 t14; cat t14/.git/objects/info/alternates; git clone -q --reference /w/up t13 t15; cat t15/.git/objects/info/alternates; git clone --reference nope ../up t16; git clone -q --reference ../up --dissociate file:///w/up t17; ls t17/.git/objects/info/alternates; git -C t17 fsck

git clone --no-local ../up t18; git -C t18 log --oneline -1; git clone -l file:///w/up t19

git clone -c user.name=Me -c core.Eol=lf --config a.b.c=1 ../up t20; cat t20/.git/config; git clone -c bad ../up t21; ls -d t21

git clone --separate-git-dir real.git ../up t22; cat t22/.git; git -C t22 status -sb; git clone --bare --separate-git-dir x ../up t23

git clone --revision refs/heads/topic ../up t24; git -C t24 for-each-ref; git -C t24 log --oneline; cat t24/.git/config; git clone --revision nope ../up t25; git clone --revision main -b main ../up t25

git init -q empty; git clone empty e1; cat e1/.git/config e1/.git/HEAD; git init -q -b odd odd; git clone odd e2; cat e2/.git/HEAD; git clone --bare odd e3; git clone -b x empty e4

git -C ../up checkout -q --detach topic; git clone ../up h1; git -C h1 status; git -C h1 branch -a; git -C ../up symbolic-ref HEAD refs/heads/gone; git clone ../up h2; git -C h2 status; git -C h2 branch -a

mkdir full empty2; touch full/x; git clone ../up full; git clone -q empty empty2; ls -A empty2

git init -q x+y; git clone "file://$PWD/x+y" u1; git clone "file://$PWD/x%2By" u2; git clone x%2By u3; git init -q "x y"; git clone "file://$PWD/x%20y" u4; git clone "file://$PWD/x%2" u5

git clone -q ../up deep/er/dir; ls deep/er/dir; git clone -q -v ../up v1; git clone --quiet ../up/ v2/; ls v2; cd ../r; git status -s
