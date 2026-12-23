use std::process::Command;
use std::sync::{Arc, Mutex};

use bashkit::{Bash, Builtin, BuiltinContext, ExecOptions, ExecResult, StreamData, async_trait};

#[tokio::test]
async fn binary_base64_head_cat_pipeline_preserves_exact_bytes() {
    let mut bash = Bash::new();
    let result = bash
        .exec("printf 'AAH//kIAfw==' | base64 -d | head -c 7 | cat")
        .await
        .unwrap();

    assert_eq!(
        result.stdout.as_bytes(),
        &[0x00, 0x01, 0xff, 0xfe, b'B', 0x00, 0x7f]
    );
}

#[tokio::test]
async fn mixed_utf8_and_invalid_bytes_survive_stdin_pipeline_and_redirect() {
    let input = StreamData::from(vec![b'h', 0xc3, 0xa9, 0xff, 0x00, b'\n']);
    let mut bash = Bash::new();
    let result = bash
        .exec_with_options(
            "cat > /blob; cat /blob | base64 -w 0",
            ExecOptions::new().stdin(input),
        )
        .await
        .unwrap();

    assert_eq!(result.stdout.text().unwrap(), "aMOp/wAK");
    assert_eq!(
        bash.fs()
            .read_file(std::path::Path::new("/blob"))
            .await
            .unwrap(),
        [b'h', 0xc3, 0xa9, 0xff, 0x00, b'\n']
    );
}

#[tokio::test]
async fn byte_output_limit_and_streaming_callback_split_without_utf8_rewrite() {
    let chunks = Arc::new(Mutex::new(Vec::<u8>::new()));
    let callback_chunks = Arc::clone(&chunks);
    let mut bash = Bash::builder()
        .limits(bashkit::ExecutionLimits::new().max_stdout_bytes(4))
        .build();
    let result = bash
        .exec_with_options(
            "printf '/wABAg==' | base64 -d",
            ExecOptions::new().streaming(Box::new(move |stdout, _stderr| {
                callback_chunks
                    .lock()
                    .unwrap()
                    .extend_from_slice(stdout.as_bytes());
            })),
        )
        .await
        .unwrap();

    assert_eq!(result.stdout.as_bytes(), &[0xff, 0x00, 0x01, 0x02]);
    assert_eq!(*chunks.lock().unwrap(), [0xff, 0x00, 0x01, 0x02]);
}

struct CopyBytes;

#[async_trait]
impl Builtin for CopyBytes {
    async fn execute(&self, ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        Ok(ExecResult::ok(ctx.stdin.cloned().unwrap_or_default()))
    }
}

#[tokio::test]
async fn custom_builtin_receives_byte_native_stdin() {
    let mut bash = Bash::builder()
        .builtin("copy-bytes", Box::new(CopyBytes))
        .build();
    let result = bash
        .exec("printf '/wD+' | base64 -d | copy-bytes")
        .await
        .unwrap();
    assert_eq!(result.stdout.as_bytes(), &[0xff, 0x00, 0xfe]);
}

#[tokio::test]
async fn execution_plan_preserves_binary_stdin() {
    let mut bash = Bash::new();
    let result = bash
        .exec("printf '/wD+' | base64 -d | timeout 1 cat")
        .await
        .unwrap();
    assert_eq!(result.stdout.as_bytes(), &[0xff, 0x00, 0xfe]);
}

#[tokio::test]
async fn c_locale_tr_filters_invalid_bytes_without_replacement_text() {
    let input = StreamData::from(vec![0xff, b'a', 0x80, b'7', 0x00, b'Z']);
    let mut bash = Bash::new();
    let result = bash
        .exec_with_options("LC_ALL=C tr -dc 'a-z0-9'", ExecOptions::new().stdin(input))
        .await
        .unwrap();

    assert_eq!(result.stdout.as_bytes(), b"a7");
}

#[tokio::test]
async fn command_substitution_drops_nuls_at_text_boundary() {
    let mut bash = Bash::new();
    let result = bash
        .exec("x=$(printf 'QQBCAA==' | base64 -d); printf '%s' \"$x\"")
        .await
        .unwrap();

    assert_eq!(result.stdout.as_bytes(), b"AB");
}

#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn binary_pipeline_matches_real_bash_byte_for_byte() {
    let script = "printf 'AAHDqf/+QgB/' | base64 -d | head -c 8 | cat";
    let expected = Command::new("bash").args(["-c", script]).output().unwrap();
    assert!(expected.status.success());

    let mut bash = Bash::new();
    let actual = bash.exec(script).await.unwrap();
    assert_eq!(actual.stdout.as_bytes(), expected.stdout);
    assert_eq!(actual.exit_code, expected.status.code().unwrap());
}

#[tokio::test]
async fn read_consumes_binary_pipeline_lines_by_raw_byte_offset() {
    let mut bash = Bash::new();
    let result = bash
        .exec("printf '/wpB' | base64 -d | { read first; read second; printf '%s' \"$second\"; }")
        .await
        .unwrap();

    assert_eq!(result.stdout.as_bytes(), b"A");
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn select_consumes_binary_pipeline_lines_by_raw_byte_offset() {
    let mut bash = Bash::new();
    let result = bash
        .exec_with_options(
            "select choice in ok; do if [ -n \"$choice\" ]; then printf '%s' \"$choice\"; break; fi; done",
            ExecOptions::new().stdin(vec![0xff, b'\n', b'1', b'\n']),
        )
        .await
        .unwrap();

    assert_eq!(
        result.stdout.as_bytes(),
        b"ok",
        "stderr: {}; exit: {}",
        result.stderr,
        result.exit_code
    );
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn iconv_repairs_cp_export_and_writes_real_bytes() {
    // Latin-1 export in, UTF-8 for text tools, then Latin-1 / UTF-16 bytes out.
    let mut bash = Bash::new();
    let result = bash
        .exec(
            "printf 'K\\366ln;1\\n' > /e.csv
             iconv -f latin1 -t utf-8 -o /e.csv /e.csv
             cut -d';' -f1 /e.csv | iconv -f utf-8 -t latin1 | od -An -tx1
             printf 'K\\303\\203\\302\\266ln' | iconv -f utf-8 -t latin1 | iconv -f utf-8 -t utf-16le | od -An -tx1",
        )
        .await
        .unwrap();
    assert_eq!(
        result.stdout.text().unwrap(),
        " 4b f6 6c 6e 0a\n 4b 00 f6 00 6c 00 6e 00\n"
    );
    assert_eq!(
        bash.fs()
            .read_file(std::path::Path::new("/e.csv"))
            .await
            .unwrap(),
        "Köln;1\n".as_bytes()
    );
}

#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn iconv_matches_real_iconv_byte_for_byte() {
    // Skip where the host has no iconv; CI runners ship glibc's.
    if Command::new("iconv").arg("-l").output().is_err() {
        return;
    }
    for script in [
        "printf 'K\\303\\266ln \\342\\202\\254\\n' | iconv -f utf-8 -t utf-16",
        "printf 'K\\303\\266ln\\n' | iconv -f utf-8 -t utf-16be",
        "printf 'K\\303\\266ln\\n' | iconv -f utf-8 -t latin1",
        "printf 'K\\366ln\\n' | iconv -f iso-8859-1 -t utf-8",
        "printf '\\377\\376a\\000\\330\\075\\336\\000' | iconv -f utf-16 -t utf-8",
        // -c exit status differs on purpose (L-ICONV-001); bytes must match.
        "printf 'a\\377b\\n' | iconv -c -f utf-8 -t utf-8; true",
        "printf 'ab\\303' | iconv -f utf-8 -t latin1",
    ] {
        let expected = Command::new("bash").args(["-c", script]).output().unwrap();
        let mut bash = Bash::new();
        let actual = bash.exec(script).await.unwrap();
        assert_eq!(actual.stdout.as_bytes(), expected.stdout, "{script}");
        assert_eq!(
            actual.exit_code,
            expected.status.code().unwrap(),
            "{script}"
        );
    }
}

#[cfg(feature = "iconv_charsets")]
#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn iconv_code_pages_match_real_iconv() {
    if Command::new("iconv").arg("-l").output().is_err() {
        return;
    }
    for script in [
        "printf 'K\\366ln \\226 5\\200\\n' | iconv -f cp1252 -t utf-8",
        "printf '\\212\\350\\n' | iconv -f CP1250 -t UTF-8",
        "printf '\\305\\240\\304\\215 \\342\\202\\254\\n' | iconv -f utf-8 -t windows-1250",
        "printf '\\244\\n' | iconv -f ISO-8859-15 -t UTF-8",
        "printf '\\344\\270\\255\\346\\226\\207\\n' | iconv -f utf-8 -t gbk",
        "printf '\\344\\270\\255\\346\\226\\207\\n' | iconv -f utf-8 -t shift_jis | iconv -f shift_jis -t utf-8",
    ] {
        let expected = Command::new("bash").args(["-c", script]).output().unwrap();
        let mut bash = Bash::new();
        let actual = bash.exec(script).await.unwrap();
        assert_eq!(actual.stdout.as_bytes(), expected.stdout, "{script}");
        assert_eq!(
            actual.exit_code,
            expected.status.code().unwrap(),
            "{script}"
        );
    }
}

#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn byte_tools_match_real_bash_on_non_utf8_input() {
    // tee, split and cut pass bytes through; text tools would print U+FFFD.
    let setup = "cd \"$(mktemp -d)\" && printf 'K\\366ln,\\377\\376\\000z\\nb,K\\303\\266ln\\200\\r\\n' > in.bin && ";
    for case in [
        "tee o.bin < in.bin && cat o.bin",
        "split -b 4 in.bin p_ && cat p_*",
        "split -l 1 in.bin q_ && cat q_ab",
        "cut -b1-3 in.bin",
        "cut -b2- --complement in.bin",
        "cut -c1-3 in.bin",
        "cut -d, -f2 in.bin",
    ] {
        let script = format!("{setup}{case}");
        let expected = Command::new("bash").args(["-c", &script]).output().unwrap();
        assert!(expected.status.success(), "{case}");
        let mut bash = Bash::new();
        let actual = bash.exec(&script).await.unwrap();
        assert_eq!(actual.stdout.as_bytes(), expected.stdout, "{case}");
        assert_eq!(actual.exit_code, 0, "{case}");
    }
}

#[tokio::test]
async fn xxd_reverse_rebuilds_exact_bytes() {
    let mut bash = Bash::new();
    let result = bash
        .exec("printf 'K\\366\\377\\000\\n' | xxd | xxd -r | od -An -tx1; printf '4bf6ff' | xxd -r -p | od -An -tx1")
        .await
        .unwrap();
    assert_eq!(
        result.stdout.text().unwrap(),
        " 4b f6 ff 00 0a\n 4b f6 ff\n"
    );
}

#[tokio::test]
#[cfg_attr(not(unix), ignore = "compares against host Unix bash/tools")]
async fn line_tools_match_real_bash_on_non_utf8_input() {
    // Issue #3191: these only compare, select or move lines, so every byte
    // must come out as it went in. \374, \304 and \200 are not valid UTF-8.
    let setup = "export LC_ALL=C; cd \"$(mktemp -d)\" && \
         printf 'b;M\\374ller;3\\r\\na;\\304rzte;1\\na;\\304rzte;1\\nc;\\303\\266;\\200' > in && \
         printf 'x\\n\\374\\n' > one && printf 'x\\n\\304\\n' > two && ";
    for case in [
        "sort in",
        "sort -u in",
        "sort -r -t';' -k2,2 in",
        "sort -n -t';' -k3 in",
        "sort -m one two",
        "sort -o in in && cat in",
        "tr '\\n' '\\0' < in | sort -z",
        "uniq in",
        "uniq -c in",
        "uniq -d in",
        "uniq one out && cat out",
        "paste in one",
        "paste -s -d'|' in",
        "tac in",
        "tac -s ';' in",
        "join -t';' <(sort in) <(sort in)",
        "join -a1 -a2 one two",
        "comm one two",
        "comm -12 one two",
        "nl in",
        "nl -b p';3' in",
        "fold -w 4 one",
        "head -3 in | fold -w 4",
        "fold -s -w 80 in",
        "shuf in | sort",
        "shuf -e a -n1",
        // Distinct invalid lines must not collapse into one.
        "printf '\\374\\n\\304\\n' | sort -u",
        "printf '\\374\\n\\304\\n' | uniq -i",
    ] {
        let script = format!("{setup}{case}");
        let expected = Command::new("bash").args(["-c", &script]).output().unwrap();
        assert!(expected.status.success(), "{case}");
        let mut bash = Bash::new();
        let actual = bash.exec(&script).await.unwrap();
        assert_eq!(actual.stdout.as_bytes(), expected.stdout, "{case}");
        assert_eq!(actual.stderr.as_bytes(), b"", "{case}");
        assert_eq!(actual.exit_code, 0, "{case}");
    }
}

#[tokio::test]
async fn rev_and_sort_check_keep_non_utf8_bytes() {
    // util-linux rev differs between versions on invalid bytes, so no oracle.
    let mut bash = Bash::new();
    let result = bash
        .exec("printf 'a\\374\\303\\266b\\n' | rev; printf 'b\\n\\374\\n\\304\\n' | sort -c")
        .await
        .unwrap();
    assert_eq!(result.stdout.as_bytes(), b"b\xc3\xb6\xfca\n");
    assert_eq!(result.stderr.as_bytes(), b"sort: -:3: disorder: \xc4\n");
    assert_eq!(result.exit_code, 1);
}

#[tokio::test]
async fn awk_and_sed_warn_once_when_input_bytes_are_replaced() {
    let mut bash = Bash::new();
    bash.exec("printf '\\374\\n\\304\\n' > /bad; printf 'ö\\n' > /good")
        .await
        .unwrap();
    for (script, warnings) in [
        ("awk '{print}' /bad /bad", 1),
        ("awk '{print}' < /bad", 1),
        ("awk 'BEGIN{while((getline l < \"/bad\")>0) print l}'", 1),
        (
            "awk 'BEGIN{while((\"cat /bad\" | getline l)>0) print l}'",
            1,
        ),
        ("sed p /bad /bad", 1),
        ("sed p < /bad", 1),
        ("awk '{print}' /good", 0),
        ("sed p < /good", 0),
        // Nothing read, nothing lost.
        ("awk 'BEGIN{print 1}' < /bad", 0),
    ] {
        let result = bash.exec(script).await.unwrap();
        let stderr = result.stderr.text().unwrap();
        assert_eq!(result.exit_code, 0, "{script}: {stderr}");
        assert_eq!(
            stderr.matches("not valid UTF-8").count(),
            warnings,
            "{script}: {stderr}"
        );
        assert_eq!(stderr.lines().count(), warnings, "{script}: {stderr}");
    }
}

#[tokio::test]
async fn hosts_can_change_seq_and_awk_output_limits() {
    use bashkit::ExecutionLimits;
    // Issue #3192.
    let seq = "seq 1 200000 > /o; echo rc=$?; tail -1 /o; seq 1 200000 | tail -1";
    let awk =
        "awk 'BEGIN{printf \"%6000d\", 1; printf \"%6000d\", 2}' > /o; echo rc=$?; wc -c < /o";

    let mut bash = Bash::new();
    let result = bash.exec(seq).await.unwrap();
    assert_eq!(result.stdout.text().unwrap(), "rc=1\n100000\n100000\n");
    assert!(result.stderr.contains("line limit (100000)"));
    let result = bash.exec(awk).await.unwrap();
    assert_eq!(result.stdout.text().unwrap(), "rc=0\n12000\n");

    let mut bash = Bash::builder()
        .limits(
            ExecutionLimits::new()
                .max_seq_lines(200_000)
                .max_seq_output_bytes(2_000_000)
                .max_awk_output_bytes(10_000),
        )
        .build();
    let result = bash.exec(seq).await.unwrap();
    assert_eq!(result.stdout.text().unwrap(), "rc=0\n200000\n200000\n");
    assert_eq!(result.stderr.text().unwrap(), "");
    let result = bash.exec(awk).await.unwrap();
    assert_eq!(result.stdout.text().unwrap(), "rc=2\n6000\n");
    assert!(
        result
            .stderr
            .contains("output limit exceeded (max 10000 bytes)")
    );
}
