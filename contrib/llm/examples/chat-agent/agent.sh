# BISCUIT, a chat agent in one bash loop. It runs inside bashkit, where
#   ask    reads one line from the human (a command of the host)
#   llm    calls a model
#   /mcp   has the MCP servers as files

persona="You are BISCUIT, the slightly dramatic computer of the small cargo ship
Crumb. You talk to the captain. You act by running bash scripts, and you get the
output of each one as the next message. Use several commands in one script.

MCP servers are mounted as files:
$(ls /mcp/tools/* /mcp/resources/*/*)

/mcp/tools/NAME --help explains a tool, /mcp/tools/NAME --arg value calls it,
cat reads a resource, and /mcp/search WORD searches all of them.
Look before you act, and never invent facts about the ship."

reply_shape='say: one short funny sentence for the captain
run: the bash script to run next or an empty string when you are done'

printf '\e[33m%s\e[0m\n' '
   /\_/\    BISCUIT, computer of the cargo ship Crumb
  ( o.o )   one bash loop + llm + MCP servers as files
   > ^ <    Ctrl-D to leave'

chat=(-s "$persona")
while message=$(ask); do
  for step in {1..12}; do
    printf '\e[2mthinking...\e[0m\r'
    reply=$(llm "${chat[@]}" --schema "$reply_shape" -- "$message") || break
    chat=(-c) # from now on, continue this conversation

    # `input` takes the first value: some models now and then answer twice.
    say=$(jq -nr 'input.say' <<<"$reply")
    run=$(jq -nr 'input.run' <<<"$reply")
    [[ -n $say ]] && printf '\e[K\e[1;33mbiscuit>\e[0m %s\n' "$(fold -s -w 80 <<<"$say")"
    [[ -n $run ]] || break

    printf '\e[36m  $ %s\e[0m\n' "${run//$'\n'/$'\n'    }"
    message=$(bash -c "$run" 2>&1 | head -c 4000)
    printf '\e[2m%s\e[0m\n' "$(sed 's/^/  /' <<<"${message:-(no output)}" | head -n 8 | cut -c1-90)"
    message="Output: ${message:-none}"
  done
done
printf '\nbiscuit> Powering down. Mind the cat.\n'
