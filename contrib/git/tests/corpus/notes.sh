git init -q . && commit one a && commit two b && commit three c

git notes add -m 'first note'

git notes

git notes list HEAD

git notes show

git log -2

git log -1 --format='%s|%N|'

git notes add -m again

git notes add -f -m 'replaced' -m 'second part'

git notes show HEAD

git notes append -m 'more' && git notes show

git notes append -m 'other' HEAD~1 && git notes show HEAD~1

git notes append --no-separator -m x && git notes append --separator='---' -m y && git notes show

git notes copy HEAD HEAD~2 && git notes show HEAD~2

git notes copy HEAD HEAD~1

git notes copy -f HEAD HEAD~1 && git notes show HEAD~1 | wc -l

echo 'from a file' >n && git notes add -f -F n HEAD~2 && git notes show HEAD~2; printf 'x\n' | git notes add -f -F - HEAD~2 && git notes show HEAD~2

git notes add -f -C "$(git notes list HEAD)" HEAD~2 && git notes show HEAD~2

git notes remove HEAD~2 && git notes list

git notes remove HEAD~2

git notes remove --ignore-missing HEAD~2

git rev-parse HEAD HEAD~1 | git notes remove --stdin && git notes list

git notes --ref=review add -m 'looks good' && git notes --ref review show

git log -1 --notes=review

git log -1 --notes='*'

git log -1 --no-notes

git log -1 --show-notes=review --format=medium

GIT_NOTES_REF=refs/notes/env git notes add -m env && GIT_NOTES_REF=refs/notes/env git notes get-ref

git config core.notesRef refs/notes/review && git notes list && git log -1 && git config --unset core.notesRef

git config notes.displayRef 'refs/notes/*' && git log -1 && git config --unset notes.displayRef

git notes prune -v

git notes add -m '' HEAD

git notes add --allow-empty -m '' HEAD && git notes list

git notes show nope

git notes nope

git notes add -m x HEAD^{tree} && git notes show HEAD^{tree}

git log --oneline refs/notes/commits | head -3

git ls-tree -r refs/notes/commits | wc -l

git notes get-ref

git show --notes HEAD | head -12

git format-patch --stdout --notes -1 | tail -20

commit four d && git notes add -m kept && git config notes.rewriteRef refs/notes/commits && tick && git commit -q --amend -m 'four b' && git notes show; git notes merge -s ours refs/notes/review

git notes edit nope
