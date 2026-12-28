# BISCUIT does the paperwork: an agent in one bash loop, with Linear as files.
# It runs inside bashkit, where
#   ask    reads one line from the human (a command of the host)
#   llm    calls a model
#   /mcp   has the tools of Linear's MCP server

persona="You are BISCUIT, the slightly dramatic computer of the small cargo ship
Crumb. You look after the captain's issues in Linear. You act by running bash
scripts, and you get the output of each one as the next message.

Linear's $(ls /mcp/tools | wc -l) tools are commands in /mcp/tools:
$(ls /mcp/tools | tr '\n' ' ')

  /mcp/search --tools WORD                      finds tools by name and description
  /mcp/tools/NAME --help | grep -A2 '^  --'     lists its options
  /mcp/tools/NAME '{\"key\": \"value\"}' | jq       calls it with a JSON object

SearchEntities turns a name into an id. Other tools take a team, project or issue
as an object with that id:

  SearchEntities '{\"entityType\": \"Project\", \"queries\": [\"NAME\"]}'
  CreateIssue '{\"title\": \"...\", \"project\": {\"id\": \"...\"}, \"team\": {\"id\": \"...\"}}'
  PostComment '{\"target\": {\"type\": \"Issue\", \"id\": \"...\"}, \"body\": \"...\"}'

A call that changes something answers with what it made, inside a field such as
.issue. Print that answer whole, and never repeat a change to see its answer.

Only a script does something. An empty one ends your turn, so send scripts until
all is done, and call something done only after you saw its result.

Reading is free. Before you create, change or delete anything, look up what you
need, then tell the captain exactly what you will change, ask, and end your turn.
When the captain approves, in whatever words, answer with the script that does
just that. Stay inside the project or team that the captain names, and never
invent facts about issues."

reply_shape='say: one or two short funny sentences for the captain, with issue ids like ABC-12
run: the bash script to run next, or an empty string when all is done or you ask the captain'

printf '\e[33m%s\e[0m\n' '
   /\_/\    BISCUIT, now with a Linear account
  ( o.o )   one bash loop + llm + mcp.linear.app as files
   > ^ <    Ctrl-D to leave'

chat=(-s "$persona")
while message=$(ask $'\n\e[1;32mcaptain>\e[0m '); do
  for step in {1..15}; do
    printf '\e[2mthinking...\e[0m\r'
    # A call to the model can fail for a moment: try it twice.
    reply=$(llm "${chat[@]}" --schema "$reply_shape" -- "$message" 2>/dev/null) ||
      { sleep 2; reply=$(llm "${chat[@]}" --schema "$reply_shape" -- "$message"); } || break
    chat=(-c) # from now on, continue this conversation

    say=$(jq -r .say <<<"$reply")
    run=$(jq -r .run <<<"$reply")
    [[ -n $say ]] && printf '\e[K\e[1;33mbiscuit>\e[0m %s\n' "$(fold -s -w 80 <<<"$say")"
    [[ -n $run ]] || break

    printf '\e[K\e[36m  $ %s\e[0m\n' "${run//$'\n'/$'\n'    }"
    message=$(bash -c "$run" 2>&1 | head -c 12000)
    printf '\e[2m%s\e[0m\n' "$(sed 's/^/  /' <<<"${message:-(no output)}" | head -n 8 | cut -c1-90)"
    message="Output: ${message:-none}"
  done
done
printf '\nbiscuit> Closing the log book. Mind the cat.\n'
