git init -q . && git config user.name 'Some One' && git config --get user.name && cat .git/config

git config list --local

git config --list --show-origin --show-scope

git config set section.key value && git config get section.key

git config set --append section.key 'second value' && git config get --all section.key

git config get section.key

git config --get-all section.key

git config --get section.key

git config section.key other

git config set --all section.key other && cat .git/config

git config --add section.key third && git config --replace-all section.key new third && git config --get-all section.key

git config set --value=new section.key newer && git config --get-all section.key

git config --unset section.key; echo $?

git config --unset-all section.key; echo $?

git config --unset section.key

git config unset nope.x

git config 'remote.or igin.url' '  spaces # and "quotes" \ back ' && cat .git/config && git config --get 'remote.or igin.url'

git config num.k 2k && git config --type=int num.k && git config --int num.k && git config --type=int --get num.k && git config --bool num.k

git config flag.on yes && git config --type=bool flag.on && git config --bool-or-int flag.on && git config --bool-or-int num.k && git config --type=int flag.on

git config p.path '~/x' && git config --type=path p.path && git config --path p.path

git config e.date '2 days ago' && git config --type=expiry-date e.never never

git config --type=expiry-date --get e.never

git config e.never

git config c.red 'bold red' && git config --type=color c.red | cat -v && git config --get-color c.none 'blue reverse' | cat -v && git config --get-color c.red | cat -v

git config --type=color c.bad nocolor

git config --get-colorbool color.ui

git config color.ui always

git config --get-colorbool color.ui true

git config --get-colorbool color.diff false

git config set --type=bool flag.off off && git config flag.off && git config --bool flag.bad 1 && git config flag.bad && git config --bool flag.bad maybe

git config set --type=nope a.b c

git config --type=int num.k abc

git config --get-regexp '^num|flag'

git config --name-only --get-regexp 'flag.*'

git config get --all --show-names --regexp 'flag.*'

git config --get-regexp nothing

git config -z --list | tr '\0' '@'

echo; git config --rename-section flag marks && git config --list | grep marks

git config --remove-section marks && cat .git/config

git config --remove-section marks

git config rename-section num.sub nope

git config rename-section num counts && git config remove-section counts

git config bad

git config 'bad key.x' y

git config .x y

git config a.1x y

git config 'a.b
c.d' y

git config -f other.cfg x.y z && cat other.cfg && git config --file other.cfg --list && git config -f missing.cfg --list

printf '[a]\n\tb = 1\n[include]\n\tpath = inc.cfg\n' >top.cfg && printf '[a]\n\tb = 2\n[c "D.e"]\n\tf\n' >inc.cfg && git config -f top.cfg --list; git config -f top.cfg --includes --list

git config -f top.cfg --includes --show-origin --get-all a.b

git config --file inc.cfg --get c.D.e.f

git config --file inc.cfg --bool c.D.e.f

git config -f inc.cfg C.D.e.F

git config -f inc.cfg c.d.e.f

printf '[a]\n b = "x\\ty" ; note\n c = one \\\n two\n d = "a;b"#x\n[A "s"] e=1\n' | git config --file - --list

printf '[broken\n' >bad.cfg; git config -f bad.cfg --list

printf '[a]\nb = "open\n' >bad.cfg; git config -f bad.cfg a.b

printf '[a]\nb = \\q\n' >bad.cfg; git config -f bad.cfg a.b

git -c x.y=1 -c x.z config --get-regexp '^x'

git -c x.y= config x.y

GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=q.a GIT_CONFIG_VALUE_0=1 GIT_CONFIG_KEY_1=q.b GIT_CONFIG_VALUE_1=2 git config --get-regexp '^q'

GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=q.a git config q.a

git --config-env=z.y=HOME config z.y

git --config-env=z.y=NOPE config z.y

git config --global a.global yes && git config --show-scope a.global && cat ~/.gitconfig && git config --global --unset a.global

git config --default fallback --get not.there

git config get --default=x not.there

printf '# top\n[k]\n\t# about v\n\tv = 1 # why\n\tw = 2\n[k]\n\tx = 3\n' >c.cfg && git config -f c.cfg k.v 9 && git config -f c.cfg k.n new && git config -f c.cfg --unset k.w && git config -f c.cfg --unset k.x && cat c.cfg; git config --comment 'by hand' m.n 1 && git config set --comment='# more' m.o 2 && tail -3 .git/config

git config -f c.cfg --fixed-value --replace-all k.v a. 9 && git config -f c.cfg --fixed-value --get k.v a. && git config -f c.cfg --get k.v 'a\.'

git config includeIf.gitdir:/w/.path ../../yes.cfg && printf '[got]\n\tit = 1\n' >yes.cfg

git config got.it

git config includeIf.onbranch:main.path ../yes.cfg && git config got.it && git checkout -q -b other && git config got.it

git config --edit

EDITOR='sed -i s/Some/Any/' git config edit && git config user.name

git config --worktree a.b c && git config a.b

git config --get-urlmatch http https://x.example/y

git config http.sslVerify true && git config http.https://x.example.proxy p && git config --get-urlmatch http https://x.example/y && git config get --url=https://x.example/z http.proxy

cd / && git config --local a.b; git config x.y

cd / && git config --blob HEAD:x a.b; cd /w/r && git add inc.cfg && git commit -qm x && git config --blob HEAD:inc.cfg --list; git config get

git config set a.b

git config --get a.b c d e

git config --get --unset a.b
