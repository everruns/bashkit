# The generator supplies driver and set_value_type.
show_help() {
  local line
  {
    IFS= read -r line # Shebang.
    while IFS= read -r line; do
      case $line in
        '# '*) printf '%s\n' "${line:2}" ;;
        '#') printf '\n' ;;
        *) break ;; # End of the header.
      esac
    done
  } < "${BASH_SOURCE[0]}"
}

usage_error() {
  printf '%s\n' "$1" "Run this script with --help for usage." >&2
  exit 2
}

own=()
fields=()
raw=()
local_options=true
while (( $# )); do
  if [[ $local_options == true ]]; then
    case $1 in
      --help) show_help; exit ;;
      --help=*|--once=*) usage_error "${1%%=*} takes no value." ;;
      --once) own+=(--once); shift; continue ;;
      --cursor=*|--cursor-file=*) own+=("${1%%=*}" "${1#*=}"); shift; continue ;;
      --cursor|--cursor-file)
        (( $# >= 2 )) && [[ $2 != --* ]] || usage_error "$1 needs a value. Use $1=VALUE for a value starting with --."
        own+=("$1" "$2")
        shift 2
        continue
        ;;
      --) local_options=false; shift; continue ;;
    esac
  fi
  if [[ $1 != --* ]]; then
    (( ${#fields[@]} == 0 )) || usage_error 'Expected an option of the form --name VALUE or --name=VALUE.'
    (( ${#raw[@]} == 0 )) || usage_error 'Pass one JSON object, or use --name VALUE options.'
    raw+=("$1")
    shift
    continue
  fi

  option=${1#--}
  name=${option%%=*}
  [[ -n $name ]] || usage_error 'Expected a name after --.'
  (( ${#raw[@]} == 0 )) || usage_error 'Pass one JSON object, or use --name VALUE options.'
  set_value_type "$name"
  [[ $value_type != json-only ]] || usage_error "Cannot infer the type of --$name. Pass a JSON object as a positional argument."
  if [[ $option == *=* ]]; then
    value=${option#*=}
  elif [[ "|$value_type|" == *'|boolean|'* && ( $# == 1 || $2 == --* ) ]]; then
    value=true
  else
    (( $# >= 2 )) && [[ $2 != --* ]] || usage_error "--$name needs a value. Use --$name=VALUE for a value starting with --."
    shift
    value=$1
  fi
  fields+=("$name" "$value_type" "$value")
  shift
done

args=(subscribe "$0" "${own[@]}" --)
if (( ${#fields[@]} )); then
  args+=(--fields "${fields[@]}")
elif (( ${#raw[@]} )); then
  args+=("${raw[@]}")
else
  args+=('{}')
fi
exec "$driver" "${args[@]}"
