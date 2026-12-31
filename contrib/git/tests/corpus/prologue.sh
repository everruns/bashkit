mkdir -p /w/home /w/r
cd /w/r
export HOME=/w/home TZ=UTC LC_ALL=C LANG=C TERM=dumb EDITOR=: PAGER=cat COLUMNS=80
export GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0 GIT_CEILING_DIRECTORIES=/w
export GIT_AUTHOR_NAME='A U Thor' GIT_AUTHOR_EMAIL=author@example.com
export GIT_COMMITTER_NAME='C O Mitter' GIT_COMMITTER_EMAIL=committer@example.com
clock=1700000000
tick() { clock=$((clock + 60)); export GIT_AUTHOR_DATE="$clock +0200" GIT_COMMITTER_DATE="$clock +0200"; }
tick
commit() { tick; printf '%s\n' "${3-$1}" > "$2"; git add "$2"; git commit -q -m "$1"; }
printf '[init]\n\tdefaultBranch = main\n' > /w/home/.gitconfig
