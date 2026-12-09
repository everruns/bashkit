# mcpfs parity corpus. Sourced with the mount directory as $1 and MODE
# (single|multi). Runs under real mcpfs (FUSE, see record.sh) and under
# Bashkit (tests/mcpfs_parity_tests.rs); stdout and exit codes must match.
# stderr is not compared: kernel errno text differs from VFS error text.
set +e
m=$1
cd "$m" || exit 1
case_() {
    printf '### %s\n' "$*"
    "$@" </dev/null 2>/dev/null
    printf '[exit %s]\n' "$?"
}
case_ ls
case_ ls tools
case_ ls resources
case_ ls skills
case_ cat search
case_ ./search --tools 'return the arguments'
case_ ./search --resources foo
case_ ./search --skills demo
case_ ./search fixture
case_ ./search
case_ ./search --nope x
case_ ./search --tools nothing-matches-this
if [[ $MODE == single ]]; then
    t=tools
    case_ find . -type f
    case_ cat tools/do_stuff
    case_ tools/do_stuff --help
    case_ tools/lookup --help
    case_ tools/bad%2Ftool --help
    case_ tools/result_format --help
    case_ tools/do_stuff
    case_ tools/do_stuff --foo 7
    case_ tools/do_stuff --foo 7 --value hi --enabled true
    case_ tools/do_stuff --foo seven
    case_ tools/do_stuff --bogus 1
    case_ tools/do_stuff '{"foo":1,"value":"x"}'
    case_ tools/do_stuff '[1]'
    case_ tools/do_stuff --pretty '{"b":1,"a":[1,2]}'
    case_ tools/do_stuff --pretty --foo 3
    case_ bash -c 'echo "{\"value\":\"stdin\"}" | tools/do_stuff -'
    case_ bash -c 'echo "  " | tools/do_stuff -'
    case_ tools/fail --foo 1
    case_ tools/rpc_error
    case_ tools/lookup --value q
    case_ tools/bad%2Ftool
    case_ tools/result_format --value null
    case_ tools/result_format --value string
    case_ tools/result_format --value text
    case_ tools/result_format --value annotated
    case_ tools/result_format --value mixed
    case_ tools/result_format --pretty --value mixed
    case_ tools/result_format --value missing
    case_ cat resources/foo/a/b/c
    case_ dd if=resources/foo/a/b/c status=none
    case_ bash -c 'od -An -tx1 resources/foo/a/blob | head -3'
    case_ bash -c 'wc -c < resources/foo/a/blob'
    case_ cat resources/foo/a/multi
    case_ cat resources/foo/a/unreadable
    case_ cat skills/org/demo/SKILL.md
    case_ cat skills/org/demo/ref/a.txt
    case_ cat skills/live/SKILL.md
    case_ ls skills/live
    case_ bash -c 'echo x > tools/new'
    case_ rm tools/do_stuff
    case_ mkdir resources/new
else
    case_ ls alpha
    case_ ls alpha/tools beta/tools
    case_ ls skills/org
    case_ find . -type f
    case_ tools/alpha:do_stuff --foo 7
    case_ tools/beta:do_stuff --foo 8
    case_ tools/alpha_only --foo 1
    case_ tools/beta_only --foo 9
    case_ alpha/tools/do_stuff --foo 2
    case_ beta/tools/fail
    case_ tools/alpha:do_stuff --help
    case_ cat skills/org/demo/SKILL.md
    case_ cat skills/org/alpha:demo/SKILL.md
    case_ cat alpha/skills/org/demo/SKILL.md
    case_ cat beta/skills/org/demo/ref/a.txt
    case_ cat skills/org/beta_only/SKILL.md
    case_ ./search --tools only
    case_ alpha/search --tools do
fi
