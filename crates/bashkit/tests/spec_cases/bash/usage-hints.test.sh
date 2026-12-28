# Messages of GNU tools for bad options and closed input (#3213)
# Expected output recorded from bash 5.2.21.

### try_help
for c in 'cut -Q' 'sort --nope' 'head -Q' 'chmod' 'chmod 600' 'basenc' 'factor -Q' 'tsort a b' 'cat --nope'; do $c < /dev/null 2>&1 | tail -1; done
### expect
Try 'cut --help' for more information.
Try 'sort --help' for more information.
Try 'head --help' for more information.
Try 'chmod --help' for more information.
Try 'chmod --help' for more information.
Try 'basenc --help' for more information.
Try 'factor --help' for more information.
Try 'tsort --help' for more information.
Try 'cat --help' for more information.
### end

### closed_stdin
for c in cat 'head -1' sort tac md5sum 'cut -c1'; do $c <&- 2>&1; echo "$c $?"; done
### expect
cat: -: Bad file descriptor
cat: closing standard input: Bad file descriptor
cat 1
head: error reading 'standard input': Bad file descriptor
head: -: Bad file descriptor
head -1 1
sort: stat failed: -: Bad file descriptor
sort 2
tac: 'standard input': read error: Bad file descriptor
tac: -: Bad file descriptor
tac 1
md5sum: -: Bad file descriptor
md5sum: standard input: Bad file descriptor
md5sum 1
cut: -: Bad file descriptor
cut: -: Bad file descriptor
cut -c1 1
### end
