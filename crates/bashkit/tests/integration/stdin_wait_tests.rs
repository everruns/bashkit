//! Commands must not wait for input they never read (#3243).
//!
//! A coproc's stdin stays open until the script closes it, so a command that
//! collects its stdin before it looks at its file operands never ends there.
//! The two lists were checked against real bash and GNU tools.

use bashkit::Bash;
use std::time::Duration;

/// Runs `script` and fails the test when it does not end.
async fn run(script: &str) -> String {
    let mut bash = Bash::new();
    let result = tokio::time::timeout(Duration::from_secs(20), bash.exec(script))
        .await
        .unwrap_or_else(|_| panic!("does not end: {script}"))
        .unwrap();
    result.stdout.to_string()
}

const FILES: &str = r#"
printf 'b 2\na 1\n' > in; printf 'a 1\nb 2\n' > srt; printf 'a 1\nc 3\n' > in2
echo '{"a":1}' > j; printf 'a,b\n1,2\n' > c.csv; mkdir -p d; echo x > d/f
printf '%s\n' '--- in' '+++ in' '@@ -1,2 +1,2 @@' '-b 2' '+b 3' ' a 1' > p
echo in > names; printf 'a: 1\n' > y; cp in in3; gzip in3
echo p > s.sed; echo '{print}' > a.awk; tar cf t.tar in
"#;

/// End with stdin open.
const DO_NOT_READ: &[&str] = &[
    r#"sed p in"#,
    r#"sed -n p in"#,
    r#"sed -e p in"#,
    r#"sed -f s.sed in"#,
    r#"sed -i s/a/b/ in"#,
    r#"sed -E -n -e 1p in"#,
    r#"sed --expression=p in"#,
    r#"sed -ne p in"#,
    r#"awk 1 in"#,
    r#"awk -f a.awk in"#,
    r#"awk -F, '{print}' c.csv"#,
    r#"awk -F , -v x=1 '{print}' c.csv"#,
    r#"awk 'BEGIN{print 1}'"#,
    r#"awk 'BEGIN{print 1} END{print 2}' in"#,
    r#"awk '{print}' x=1 in"#,
    r#"join srt in2"#,
    r#"join -1 1 -2 1 srt in2"#,
    r#"join -t, c.csv c.csv"#,
    r#"comm srt in2"#,
    r#"comm -12 srt in2"#,
    r#"diff in in2"#,
    r#"diff -u in in2"#,
    r#"cmp in in2"#,
    r#"jq . j"#,
    r#"jq -r .a j"#,
    r#"jq -n 1"#,
    r#"jq --arg x 1 .a j"#,
    r#"jq --argjson x 1 .a j"#,
    r#"cut -c1 in"#,
    r#"cut -d ' ' -f 1 in"#,
    r#"cut -d' ' -f1 in"#,
    r#"rg a in"#,
    r#"rg -e a in"#,
    r#"rg -n a d"#,
    r#"xargs -a names cat"#,
    r#"xargs -a names -n 1 echo"#,
    r#"xargs --arg-file=names echo"#,
    r#"paste in in2"#,
    r#"paste -d , in in2"#,
    r#"paste -s in"#,
    r#"uniq in"#,
    r#"uniq -c in"#,
    r#"uniq -f 1 in"#,
    r#"nl in"#,
    r#"nl -b a in"#,
    r#"fold -w 3 in"#,
    r#"fold in"#,
    r#"expand in"#,
    r#"expand -t 4 in"#,
    r#"unexpand -a in"#,
    r#"fmt in"#,
    r#"fmt -w 30 in"#,
    r#"column -t in"#,
    r#"column -s , -t c.csv"#,
    r#"base64 in"#,
    r#"base64 -d in"#,
    r#"base64 -w 0 in"#,
    r#"base32 in"#,
    r#"split -l 1 in d/x"#,
    r#"split in"#,
    r#"gzip -k in"#,
    r#"gzip -dc in3.gz"#,
    r#"gunzip -c in3.gz"#,
    r#"zcat in3.gz"#,
    r#"bzip2 -k in"#,
    r#"tar tf t.tar"#,
    r#"tar cf u.tar in"#,
    r#"tar -xf t.tar"#,
    r#"patch in p"#,
    r#"patch -i p in"#,
    r#"patch in -i p"#,
    r#"strings in"#,
    r#"strings -n 2 in"#,
    r#"od -c in"#,
    r#"xxd in"#,
    r#"tsort in"#,
    r#"numfmt 1000"#,
    r#"numfmt --to=si 1000"#,
    r#"factor 12"#,
    r#"expr 1 + 1"#,
    r#"dd if=in"#,
    r#"dd if=in of=out"#,
    r#"dd if=in bs=1 count=2"#,
    r#"iconv -f utf8 -t utf8 in"#,
    r#"pr in"#,
    r#"sum in"#,
    r#"b2sum in"#,
    r#"md5sum -c in"#,
    r#"stat in"#,
    r#"file in"#,
    r#"date"#,
    r#"date -d 2020-01-01"#,
    r#"date -f names"#,
    r#"cp in q"#,
    r#"mv in q"#,
    r#"rm in"#,
    r#"rm -f in"#,
    r#"ln -s in q"#,
    r#"find . -name in"#,
    r#"find . -name in -exec cat {} \;"#,
    r#"tree"#,
    r#"grep a in"#,
    r#"grep -r a ."#,
    r#"egrep a in"#,
    r#"grep -f names in"#,
    r#"sort in"#,
    r#"sort -k 1 in"#,
    r#"tac in"#,
    r#"rev in"#,
    r#"wc in"#,
    r#"tail -n 1 in"#,
    r#"head -n 1 in"#,
    r#"csplit in 2"#,
    r#"truncate -s 0 in"#,
    r#"yq . y"#,
    r#"builtin echo x"#,
    r#"tput cols"#,
    r#"unzip -l in"#,
    r#"zip z.zip in"#,
    r#"md5sum in"#,
    r#"awk 'BEGIN{while(("cat in"|getline x)>0) print x}'"#,
    r#"awk '{print; getline y < "in2"}' in"#,
    r#"sed --expr=p in"#,
    r#"cut -d - -f 1 in"#,
    r#"head -n -1 in"#,
    r#"tail -n +2 in"#,
    r#"jq -c . j j"#,
    r#"jq --slurpfile a j -n '$a'"#,
    r#"rg --files"#,
    r#"dd if=in count=1 bs=2 skip=1"#,
    r#"sort --key=1 in"#,
    r#"sort --key 1 in"#,
    r#"grep -m 1 a in"#,
    r#"grep --include '*.x' -r a ."#,
    r#"sort -o out in"#,
    r#"xargs --arg-file names echo"#,
    r#"diff -U 1 in in2"#,
    r#"base64 --wrap 5 in"#,
    r#"split --lines 1 in d/y"#,
    r#"date -r in"#,
    r#"comm srt"#,
    r#"join srt"#,
    r#"diff in"#,
    r#"sed"#,
    r#"cut nofile"#,
    r#"patch nofile nofile2"#,
    r#"make -f nofile"#,
    r#"uniq in out"#,
    r#"tar -tf t.tar"#,
    r#"tar --list --file=t.tar"#,
];

/// Read stdin, so they end only once it is closed.
const READ: &[&str] = &[
    r#"sed p in -"#,
    r#"awk '{print}' x=1"#,
    r#"rg a"#,
    r#"tee x"#,
    r#"rm -i in"#,
    r#"xargs echo"#,
    r#"grep a"#,
];

#[tokio::test]
async fn file_operands_do_not_wait_for_stdin() {
    for command in DO_NOT_READ {
        if cfg!(not(feature = "jq")) && command.starts_with("jq") {
            continue;
        }
        let script = format!(
            "{FILES}\ncoproc {{\n{{\n{command}\n}} > out 2>&1\necho end\n}}\n\
             read -r x <&\"${{COPROC[0]}}\"; echo \"$x\""
        );
        assert_eq!(run(&script).await, "end\n", "{command}"); // debug-ok: assert-failure message
    }
}

/// The other side of the table: what does read must still get late input.
#[tokio::test]
async fn readers_wait_for_late_input() {
    for command in READ {
        if cfg!(not(feature = "jq")) && command.starts_with("jq") {
            continue;
        }
        let piped = run(&format!(
            "{FILES}\nprintf 'in 1\\nin2 2\\n' > late\n{{ {command}\n}} < late 2>&1"
        ))
        .await;
        let late = run(&format!(
            "{FILES}\n{{ sleep 0.02; echo in 1; sleep 0.02; echo in2 2; }} | {{ {command}\n}} 2>&1"
        ))
        .await;
        assert_eq!(late, piped, "{command}"); // debug-ok: assert-failure message
    }
}

/// `read` takes what it needs from a pipe that stays open, and `-t` ends the
/// wait.
#[tokio::test]
async fn read_stops_at_its_record_or_timeout() {
    let out = run(r#"
coproc { printf 'ab;cde'; sleep 0.6; printf 'f;'; cat; }
exec 5<&"${COPROC[0]}"
read -d ';' x <&5; echo "$? [$x]"
read -n 2 x <&5; echo "$? [$x]"
read -N 1 x <&5; echo "$? [$x]"
read -t 0 <&5; echo $?
read -t 0.05 x <&5; echo "$? [$x]"
read -t 5 -u 5 -d ';' x; echo "$? [$x]"
"#)
    .await;
    assert_eq!(out, "0 [ab]\n0 [cd]\n0 [e]\n1\n142 []\n0 [f]\n");

    // What came before the time ran out is assigned and used up.
    let out = run(r#"{ printf par; sleep 0.5; echo tial; } | {
  read -t 0.05 a; echo "$? [$a]"; read a; echo "$? [$a]"; }
echo x | { sleep 0.05; read -t 0; echo $?; cat; }"#)
    .await;
    assert_eq!(out, "142 [par]\n0 [tial]\n0\nx\n");
}

/// A command inside a loop uses up what it reads, and only that.
#[tokio::test]
async fn a_reader_in_a_loop_uses_up_its_input() {
    let out = run(
        r#"
printf '1\n2\n3\n' > f
for c in 'sed s/^/s/' "awk '{print \"a\" \$0}'" 'cut -c1' 'paste -s' 'grep .' 'xargs echo' \
    'dd bs=2 count=1 status=none' 'head -n 1' 'sed 1q' 'grep -m1 .' 'sed p f' 'rm nofile' 'sort -k 1 f'; do
  while read -r x; do eval "$c" > out 2>&1; echo "$x:$(tr '\n\t' ',,' < out)"; done < f
done | grep -v :rm
{ dd bs=1 count=3 status=none; echo; cat; } <<< abcdef"#,
    )
    .await;
    assert_eq!(
        out,
        r"1:s2,s3,
1:a2,a3,
1:2,3,
1:2,3,
1:2,3,
1:2 3,
1:2,
3:
1:2,
3:
1:2,
3:
1:2,
3:
1:1,1,2,2,3,3,
2:1,1,2,2,3,3,
3:1,1,2,2,3,3,
1:1,2,3,
2:1,2,3,
3:1,2,3,
abc
def
"
    );
}
