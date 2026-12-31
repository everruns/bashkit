git init -q . && for i in 1 2 3 4 5 6 7 8 9 10; do commit "c$i" f "line $i"; git tag "t$i"; done

git bisect start

git bisect log

git bisect bad

git bisect good t1

git bisect log

git bisect visualize --oneline 2>&1 | head -5

git bisect terms

git bisect good

git status

git bisect bad

git bisect skip

git bisect log

git bisect replay nowhere

git bisect reset

git status -sb

git bisect start t10 t2

git bisect skip t4..t6

git bisect good t3

git bisect bad t7

git bisect reset t5 && git log --oneline -1

git checkout -q main && git bisect start --term-new=broken --term-old=fixed; git bisect broken t9

git bisect fixed t3

git bisect terms --term-new

git bisect terms --term-good

git bisect bad

git bisect log >../log

git bisect reset

git bisect replay ../log

git bisect reset

printf '#!/bin/sh\ngrep -q "line [1-6]$" f\n' >../check && chmod +x ../check && git bisect start t10 t1 && git bisect run sh ../check; git bisect reset

git bisect start t10 t1 && git bisect run sh -c 'case $(cat f) in *5) exit 125;; *4|*3|*2|*1) exit 0;; esac; exit 1'

git bisect reset

git bisect start t10 t1 && git bisect run sh -c 'exit 200'

git bisect reset

git bisect start --no-checkout t10 t1 && git rev-parse BISECT_HEAD && git bisect good && cat f

git bisect reset

git bisect start --first-parent t10 t1 -- f

git bisect next

git bisect reset

git bisect start --term-new=bisect

git bisect start --term-new=good --term-old=x

git bisect start nope t1

git bisect good t1

git bisect reset

git bisect start t1 t10

git bisect reset

git bisect start

git bisect bad t8 && git bisect good t1 t2 t3

git for-each-ref refs/bisect

git bisect reset

git for-each-ref refs/bisect

git checkout -q -b side t4 && commit s1 g && commit s2 g && git checkout -q main && tick && git merge -q --no-edit side && commit after h && git bisect start HEAD t2; git bisect good side

git bisect good

git bisect good

git bisect reset

git bisect start side t8

git bisect reset

git bisect nope

git bisect run

git bisect skip
