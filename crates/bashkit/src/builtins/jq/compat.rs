//! jq-compatibility shim definitions prepended to every filter.
//!
//! jaq is ~95% jq-compatible but its stdlib has gaps. We patch them here
//! so LLM-generated filters that target real jq compile and produce
//! the expected output.
//!
//! Important decisions:
//!  - `setpath` / `leaf_paths`: not in jaq stdlib; reimplemented in jq syntax.
//!  - `del` / `pick`: jq's definitions. jaq's `del` is `f |= empty`, which
//!    deletes one path after the other (see `jaq_json/delete.rs`), and its
//!    `pick` knows no arrays.
//!  - `INDEX` / `JOIN` / `format` / `toarray`: not in jaq stdlib.
//!  - `match` / `scan`: jaq's defaults differ subtly from jq; we override.
//!    For `scan`, real jq's `scan(re; flags)` with empty flags is global by
//!    default — we explicitly add `g` if not already present in `flags` to
//!    avoid a double-`g` regex compile error from `"g" + "g"`.
//!  - `scan` / `capture` / `join` / `ltrimstr` / `rtrimstr` /
//!    `from_entries` / `IN` / `tostream` / `fromstream` /
//!    `truncate_stream`: jq 1.7's definitions (capture groups in `scan`,
//!    null for an unmatched group, null joins as "", non-strings pass
//!    through the trim filters).
//!  - `join`: jq's own definition folds with `(if . == null then "" else
//!    . + $x end) + $elem`, which keeps the accumulator reachable while the
//!    right operand is evaluated. A shared accumulator cannot be appended to
//!    in place, so every element copied the whole result and `join` was
//!    quadratic: 68 s for 300k elements. The definition below coerces the
//!    elements first and then folds with the accumulator as the left operand
//!    of a single add (`. + ($x + $s)`), which is linear -- 14 s for the same
//!    300k. See knowledge/runtimes/jaq-json-vendor.md for the measurements
//!    and the rule; `join_follows_jq` pins the observable behaviour.
//!  - `halt_error`: jq prints a string as is, null as nothing, and other
//!    values as JSON plus a newline, then halts (the run loop turns the
//!    halt into the command's exit code, never a process exit).
//!  - `implode` / `strptime` / `fromdate` / `@base64d`: jq's handling of
//!    invalid code points (U+FFFD), its strptime error text, and unpadded
//!    base64 input.
//!  - `@tsv` / `@csv`: jaq-std doesn't define them. Strict variants reject
//!    non-scalars with a runtime error matching real jq's wording.
//!  - `input_filename` / `input_line_number`: bashkit threads these as
//!    global variables (`$__bashkit_filename__`, `$__bashkit_lineno__`)
//!    that the main loop sets per-input. Real jq tracks per-file state;
//!    our stubs return `null` / `0` when stdin is the source.
//!  - `env` / `$ENV`: bound to a synthesized env object built from
//!    `ctx.env + ctx.variables`, never the host process env. (TM-INF-013)

/// Internal global variable name used to pass shell env to jq's `env` filter.
/// SECURITY: Replaces std::env::set_var() which was thread-unsafe and leaked
/// host process env vars (TM-INF-013).
pub(super) const ENV_VAR_NAME: &str = "$__bashkit_env__";

/// Public `$ENV` variable name. Real jq exposes the environment as both the
/// `env` function and the `$ENV` variable; bashkit binds both.
pub(super) const PUBLIC_ENV_VAR_NAME: &str = "$ENV";

/// Internal per-input filename, set by the main loop. Mirrors jq's
/// `input_filename` builtin which returns null for stdin.
pub(super) const FILENAME_VAR_NAME: &str = "$__bashkit_filename__";

/// Internal per-input line number. jq's `input_line_number` returns 0
/// when no input has been consumed.
pub(super) const LINENO_VAR_NAME: &str = "$__bashkit_lineno__";

/// `$ARGS` global, populated from `--args` / `--jsonargs` / `--arg` / `--argjson`.
pub(super) const ARGS_VAR_NAME: &str = "$ARGS";

/// Compatibility definitions appended to jaq's prelude. Each definition
/// comes before the ones that use it because jaq resolves in source order.
pub(super) const JQ_COMPAT_DEFS: &str = r#"
def setpath(p; v):
  p as $p | v as $v |
  def _bashkit_setpath($path; $value):
    if ($path | length) == 0 then $value
    else $path[0] as $k |
      (if . == null then
        if ($k | type) == "number" or ($k | type) == "object" then [] else {} end
      else . end) |
      .[$k] |= _bashkit_setpath($path[1:]; $value)
    end;
  _bashkit_setpath($p; $v);
def leaf_paths: paths(scalars);
def delpaths($paths): _bk_delpaths($paths);
def del(f): _bk_delpaths([path(f)]);
def pick(f):
  . as $top | reduce path(f) as $p (null; setpath($p; $top | getpath($p)));
def INDEX(stream; f): reduce stream as $row ({}; .[$row | f | tostring] |= $row);
def INDEX(f): INDEX(.[]; f);
def JOIN($idx; f): [.[] | [., $idx[f]]];
def JOIN($idx; stream; f): stream | [., $idx[f]];
def JOIN($idx; stream; f; join): stream | [., $idx[f]] | join;
def toarray: if type == "array" then . else [.] end;
def match(re; flags):
  matches(re; flags)[] |
  .[0] as $m |
  { offset: $m.offset, length: $m.length, string: $m.string,
    captures: [.[1:][] |
      (if has("name") then .name else null end) as $name |
      if .offset < 0 then { offset: .offset, string: null, length: .length, name: $name }
      else { offset: .offset, length: .length, string: .string, name: $name } end] };
def match(re): match(re; "");
def scan(re; flags):
  match(re; if (flags | test("g")) then flags else "g" + flags end)
  | if (.captures | length) > 0 then [.captures[].string] else .string end;
def scan(re): scan(re; "");
def capture(re; flags):
  match(re; flags)
  | reduce (.captures[] | select(.name != null)) as $c ({}; . + {($c.name): $c.string});
def capture(re): capture(re; "");
# `join`: fold with the accumulator as the left operand of ONE add, and with
# the right operand fully parenthesized, or the accumulator is shared at the
# add and every element copies it (quadratic -- see the module docs). The
# leading separator the fold prepends is sliced off at the end; arrays of 0 or
# 1 element never reach the fold, so `["a"] | join(1)` still succeeds like jq,
# and `$p[0] + $x` reproduces jq's error (and its operand order) for a
# non-addable separator as soon as a second element exists.
def _bk_joinstr:
  if . == null then ""
  elif type == "string" then .
  elif type == "boolean" or type == "number" then tojson
  else "" + . end;
def join($x):
  [.[] | _bk_joinstr] as $p
  | if ($p | length) <= 1 then ("" + ($p[0] // ""))
    else ($p[0] + $x) as $_sep_is_addable
       | reduce $p[] as $s (""; . + ($x + $s))
       | .[($x | length):]
    end;
def _bk_ltrimstr($x): ltrimstr($x);
def _bk_rtrimstr($x): rtrimstr($x);
def ltrimstr($x):
  if type == "string" and ($x | type) == "string" then _bk_ltrimstr($x) else . end;
def rtrimstr($x):
  if type == "string" and ($x | type) == "string" then _bk_rtrimstr($x) else . end;
def from_entries:
  reduce .[] as $x ({};
    . + { ($x | .key // .Key // .name // .Name):
          ($x | if has("value") then .value else .Value end) });
def IN(s): any(s == .; .);
def IN(src; s): any(src == s; .);
def _bk_postorder: (.[]? | _bk_postorder), .;
def tostream:
  path(_bk_postorder) as $p
  | getpath($p)
  | reduce path(.[]?) as $q ([$p, .]; [$p + $q]);
def fromstream(f):
  { x: null, e: false } as $init
  | foreach f as $i ($init;
      if .e then $init else . end
      | if $i | length == 2
        then setpath(["e"]; $i[0] | length == 0) | setpath(["x"] + $i[0]; $i[1])
        else setpath(["e"]; $i[0] | length == 1) end;
      if .e then .x else empty end);
def truncate_stream(stream):
  . as $n | null | stream
  | if (.[0] | length) > $n then setpath([0]; .[0][$n:]) else empty end;
def _bk_implode: implode;
def implode:
  map(if type == "number" and (. > 1114111 or (. >= 55296 and . <= 57343))
      then 65533 else . end)
  | _bk_implode;
def strptime($f):
  if type != "string" or ($f | type) != "string" then
    error("strptime/1 requires string inputs and arguments")
  else
    . as $s
    | try (_bk_strptime($f) | gmtime)
      catch error("date \($s | tojson) does not match format \($f | tojson)")
  end;
def localtime: _bk_wall_time | gmtime;
def fromdateiso8601: strptime("%Y-%m-%dT%H:%M:%SZ") | mktime;
def fromdate: fromdateiso8601;
def @base64d:
  tostring | . as $s
  | (sub("=+$"; "")) as $t
  | ($t | length % 4) as $r
  | if $r == 1 then error("string (\($s | tojson)) trailing base64 byte found")
    else
      ($t + (if $r == 2 then "==" elif $r == 3 then "=" else "" end))
      | try decode_base64
        catch error("string (\($s | tojson)) is not valid base64 data")
    end;
def halt_error($code):
  (if type == "string" then . elif . == null then empty else tojson + "\n" end
   | stderr_empty), halt($code);
def halt_error: halt_error(5);
def @tsv:
  [.[] |
    if type == "string" then
      (split("\\") | join("\\\\"))
      | (split("\t") | join("\\t"))
      | (split("\r") | join("\\r"))
      | (split("\n") | join("\\n"))
    elif type == "number" or type == "boolean" then tostring
    elif . == null then ""
    else error("\(type) (\(tojson)) is not valid in a tsv row")
    end
  ] | join("\t");
def @csv:
  [.[] |
    if type == "string" then
      "\"" + (split("\"") | join("\"\"")) + "\""
    elif type == "number" or type == "boolean" then tostring
    elif . == null then ""
    else error("\(type) (\(tojson)) is not valid in a csv row")
    end
  ] | join(",");
def format($f):
  if $f == "text" then @text elif $f == "json" then @json
  elif $f == "csv" then @csv elif $f == "tsv" then @tsv
  elif $f == "html" then @html elif $f == "uri" then @uri
  elif $f == "sh" then @sh elif $f == "base64" then @base64
  elif $f == "base64d" then @base64d
  elif ($f | type) == "string" then error("\($f) is not a valid format")
  else error("\($f | type) (\($f | tojson)) is not a valid format") end;
"#;

/// Start the main expression with the helpers that read invocation globals.
/// Keeping a definition prefix also preserves the existing grammar for user
/// filters. `module`, `include`, and `import` directives can only occur
/// before the definitions in jaq's parser.
pub(super) fn build_global_defs() -> String {
    format!(
        "def env: {ENV_VAR_NAME};\n\
         def input_filename: {FILENAME_VAR_NAME};\n\
         def input_line_number: {LINENO_VAR_NAME};\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prelude_includes_setpath() {
        let defs = jaq_core::load::parse(JQ_COMPAT_DEFS, |parser| parser.defs()).unwrap();
        assert!(defs.iter().any(|def| def.name == "setpath"));
    }

    #[test]
    fn build_global_defs_includes_env_def() {
        let prefix = build_global_defs();
        assert!(prefix.contains("def env: $__bashkit_env__"));
    }

    #[test]
    fn build_global_defs_includes_filename_def() {
        let prefix = build_global_defs();
        assert!(prefix.contains("def input_filename: $__bashkit_filename__"));
    }

    #[test]
    fn build_global_defs_includes_lineno_def() {
        let prefix = build_global_defs();
        assert!(prefix.contains("def input_line_number: $__bashkit_lineno__"));
    }

    #[test]
    fn tsv_rejects_arrays_in_compat_def() {
        // The compat-def text must include the explicit error for non-scalars.
        assert!(JQ_COMPAT_DEFS.contains("is not valid in a tsv row"));
    }

    #[test]
    fn csv_rejects_arrays_in_compat_def() {
        assert!(JQ_COMPAT_DEFS.contains("is not valid in a csv row"));
    }

    #[test]
    fn scan_avoids_double_g_in_compat_def() {
        // The compat-def must check for existing 'g' in flags before prepending.
        assert!(JQ_COMPAT_DEFS.contains(r#"flags | test("g")"#));
    }
}
