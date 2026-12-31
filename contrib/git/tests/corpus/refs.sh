git init -q . && commit one a && commit two b && tick && git tag -a v1 -m $'release one\n\nthe body\nspans lines' && git tag light && git branch topic HEAD~1 && git update-ref refs/remotes/origin/main HEAD~1 && git config branch.main.remote origin && git config branch.main.merge refs/heads/main && git config remote.origin.url /x && git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'

git for-each-ref

git for-each-ref --format='%(refname) %(refname:short) %(refname:lstrip=1) %(refname:rstrip=1) %(refname:strip=2) %(refname:lstrip=-1)'

git for-each-ref --format='%(objecttype) %(objectsize) %(objectname:short) %(objectname:short=10) %(deltabase) %(*objectname) %(*objecttype)'

git for-each-ref --format='%(tree) %(tree:short) %(parent) %(parent:short) %(numparent)' refs/heads

git for-each-ref --format='%(author)|%(authorname)|%(authoremail)|%(authoremail:trim)|%(authoremail:localpart)|%(authordate)' refs/heads

git for-each-ref --format='%(committer)|%(committername)|%(committeremail)|%(committerdate:iso)|%(committerdate:unix)' refs/heads/main

git for-each-ref --format='%(tag)|%(type)|%(object)|%(tagger)|%(taggername)|%(taggeremail)|%(taggerdate:short)|%(creator)|%(creatordate:rfc)' refs/tags

git for-each-ref --format='%(subject)|%(subject:sanitize)|%(body)|%(contents:subject)|%(contents:body)|%(contents:size)|%(contents:lines=2)|%(contents:signature)' refs/tags

git for-each-ref --format='%(refname:short) %(upstream) %(upstream:short) %(upstream:track) %(upstream:trackshort) %(upstream:track,nobracket) %(upstream:remotename) %(upstream:remoteref) %(push) %(push:short)' refs/heads

git for-each-ref --format='%(HEAD)%(if)%(HEAD)%(then)now%(else)not%(end) %(if:equals=topic)%(refname:short)%(then)T%(end) %(if:notequals=topic)%(refname:short)%(then)N%(end)' refs/heads

git for-each-ref --format='%(align:12)%(refname:short)%(end)|%(align:12,right)%(refname:short)%(end)|%(align:width=12,position=middle)%(refname:short)%(end)|%%|%41' refs/heads

git for-each-ref --format='%(color:red)%(refname:short)%(color:reset)' --color=always refs/heads | cat -v

git for-each-ref --sort=-refname --format='%(refname)'

git for-each-ref --sort=objecttype --sort=-creatordate --format='%(refname)'

git tag v10 && git tag v2 && git for-each-ref --sort=version:refname --format='%(refname:short)' refs/tags

git tag --sort=-v:refname

git for-each-ref --count=2 --format='%(refname)'

git for-each-ref --points-at=HEAD~1 --format='%(refname)'

git for-each-ref --contains=HEAD --format='%(refname)'

git for-each-ref --no-contains=HEAD --format='%(refname)'

git for-each-ref --merged=topic --format='%(refname)'

git for-each-ref --no-merged=topic --format='%(refname)'

git for-each-ref --exclude=refs/tags --format='%(refname)'

git for-each-ref --ignore-case 'refs/heads/T*'

git for-each-ref --shell --format='x=%(subject)'

git for-each-ref --perl --format='x=%(refname);' refs/heads

git for-each-ref --python --format='%(refname)' refs/heads

git for-each-ref --tcl --format='%(refname)' refs/heads

git for-each-ref --format='%(nope)'

git for-each-ref --sort=nope

git for-each-ref --format='%(if)x'

git for-each-ref --format='%(refname:nope)'

git for-each-ref --format='%(align)x%(end)'

printf 'refs/heads/main\nrefs/tags\n' | git for-each-ref --stdin --format='%(refname)'

git for-each-ref --format='%(ahead-behind:topic) %(describe) %(raw:size)' refs/heads

git for-each-ref --include-root-refs --format='%(refname) %(symref)' | sort

git for-each-ref --omit-empty --format='%(if:equals=main)%(refname:short)%(then)here%(end)'

git show-ref

git show-ref --head -d | sort

git show-ref --heads

git show-ref --branches --tags -s

git show-ref --abbrev=8 main

git show-ref nope

git show-ref --verify refs/heads/main

git show-ref --verify -q refs/heads/nope

git show-ref --verify main

git show-ref --exists refs/heads/main

git show-ref --exists refs/heads/nope

printf 'x refs/heads/main\ny refs/heads/new\n' | git show-ref --exclude-existing

git update-ref refs/heads/new HEAD && git update-ref -m 'why not' --create-reflog refs/heads/new HEAD~1 HEAD && git reflog show new

git update-ref refs/heads/new HEAD HEAD

git update-ref -d refs/heads/new HEAD

git update-ref -d refs/heads/new

git rev-parse -q --verify new

git update-ref refs/heads/x nope

git update-ref refs/heads/a..b HEAD

git update-ref nope HEAD

git update-ref refs/heads/main/deep HEAD

git update-ref refs/heads/blob HEAD:a

printf 'create refs/heads/s1 HEAD\nupdate refs/heads/s2 HEAD~1\nverify refs/heads/topic HEAD~1\n' | git update-ref --stdin && git for-each-ref refs/heads

printf 'start\nupdate refs/heads/s1 HEAD~1 HEAD\ndelete refs/heads/s2\nprepare\ncommit\n' | git update-ref --stdin && git for-each-ref refs/heads

printf 'start\ncreate refs/heads/s3 HEAD\nabort\n' | git update-ref --stdin

printf 'create refs/heads/s1 HEAD\n' | git update-ref --stdin

printf 'verify refs/heads/s1 HEAD\n' | git update-ref --stdin

printf 'nope x\n' | git update-ref --stdin

printf 'update refs/heads/s1\n' | git update-ref --stdin

printf 'update refs/heads/s1\0HEAD\0\0' | git update-ref -z --stdin && git rev-parse s1

printf 'symref-create refs/heads/sym refs/heads/main\n' | git update-ref --stdin && git symbolic-ref refs/heads/sym

printf 'symref-update refs/heads/sym refs/heads/topic\n' | git update-ref --no-deref --stdin

git symbolic-ref refs/heads/sym

printf 'symref-delete refs/heads/sym\n' | git update-ref --no-deref --stdin

git symbolic-ref refs/heads/sym

git symbolic-ref HEAD

git symbolic-ref --short HEAD

git symbolic-ref -m moved HEAD refs/heads/topic

git symbolic-ref HEAD

git symbolic-ref HEAD refs/heads/main

git symbolic-ref HEAD x

git symbolic-ref refs/heads/main

git symbolic-ref -q refs/heads/main

git symbolic-ref refs/heads/alias refs/heads/topic && git update-ref refs/heads/alias HEAD && git rev-parse topic && git update-ref --no-deref refs/heads/alias HEAD~1 && git rev-parse topic alias

git symbolic-ref -d refs/heads/alias

git symbolic-ref refs/heads/alias refs/heads/topic && git symbolic-ref --delete refs/heads/alias

git symbolic-ref --delete HEAD

for n in heads/ok a..b 'a b' a. .a a.lock a/ /a a//b '@' '@{x' 'a~1' 'a^' 'a:b' 'a?' 'a*' 'a[' a@b; do git check-ref-format "refs/$n"; echo "$n $?"; done

git check-ref-format --normalize refs//heads//x

git check-ref-format --allow-onelevel main; echo $?

git check-ref-format main; echo $?

git check-ref-format --refspec-pattern 'refs/*'; echo $?

git check-ref-format --branch main

git check-ref-format --branch '@{-1}'

git check-ref-format --branch -x

git pack-refs --all && cat .git/packed-refs && git for-each-ref | wc -l && git update-ref -d refs/tags/v2 && git tag -d v10 && cat .git/packed-refs

git pack-refs --include='refs/heads/t*' --no-prune

git pack-refs --auto

git tag -l

git tag -l 'v*' -n

git tag -l -n3

git tag --points-at HEAD

git tag --contains HEAD~1

git tag --no-contains HEAD

git tag --merged

git tag --column=always

git tag -l --format='%(refname:short) %(objecttype)'

git tag light

git tag -f light HEAD~1

git tag -d nope

git tag 'a b'

git tag new nope

git tag -a empty -m ''

git tag -a -F a filetag && git cat-file -p filetag

git tag -m implied annot && git cat-file -t annot

git tag -v light

git tag -v v1

git tag -a trailer -m subj --trailer 'Reviewed-by: X' && git cat-file -p trailer

git tag --cleanup=verbatim -a verb -m '# kept' && git cat-file -p verb

git tag -a nested -m x v1 && git cat-file -p nested | head -3

git tag --create-reflog logged && git reflog show logged

git show v1

git show light

git show nested

git name-rev HEAD HEAD~1

git name-rev --name-only HEAD

git name-rev --tags HEAD

git name-rev --refs='refs/heads/*' HEAD~1

git name-rev --all

git name-rev --no-undefined --refs='x*' HEAD

git name-rev --always --refs='x*' HEAD

git name-rev --exclude='v*' --tags HEAD

git rev-parse HEAD | sed 's/$/ and text/' | git name-rev --annotate-stdin

git rev-parse HEAD | git name-rev --annotate-stdin --name-only

git name-rev nope

git reflog

git reflog show HEAD@{0} -1

git reflog list

git reflog exists refs/heads/main

git reflog exists refs/heads/nope

git reflog delete main@{1}

git reflog show main

git reflog delete --rewrite --updateref main@{0}

git reflog expire --expire=now --all -n --verbose

git reflog expire --expire=all --all

git reflog

git reflog delete

git reflog delete main

git reflog nope

git show-branch

git show-branch --all --sha1-name

git show-branch --topo-order main topic

git show-branch --more=2 main

git show-branch --list

git show-branch --merge-base main topic

git show-branch --independent main topic

git show-branch --current topic

git show-branch --no-name main topic

git show-branch --sparse --topics main topic
