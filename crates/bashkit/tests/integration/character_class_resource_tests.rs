//! THREAT[TM-DOS-031]: each class such as `[[:lower:]]` in a pattern stands for
//! thousands of letters once the text is not ASCII. Many of them must not
//! multiply into memory or time. Runs in a supervised child (`bounded_child`).

use std::time::{Duration, Instant};

use super::bounded_child;

const CHILD: &str = "BASHKIT_CHARACTER_CLASS_CHILD";

#[test]
#[cfg(unix)]
fn many_classes_on_many_letters_are_bounded() {
    bounded_child::run(
        "character-classes",
        CHILD,
        "character_class_resource_tests::character_class_child",
    );
}

#[test]
fn character_class_child() {
    if !bounded_child::is_child(CHILD) {
        return;
    }
    bounded_child::on_small_stack(|| async {
        let many: String = ('\u{4e00}'..).take(4000).collect();
        let few = "äöü".repeat(100);
        let classes = "[[:lower:]]".repeat(50_000);
        let one_bracket = format!("[{}]", "[:punct:]".repeat(50_000));
        for (what, test) in [
            ("replace", format!("x=${{v//{classes}/x}}")),
            ("one bracket", format!("x=${{v//{one_bracket}/x}}")),
            ("remove", format!("x=${{v##*{classes}}}")),
            ("extglob", format!("[[ $v == +({classes}) ]]")),
            ("regex", format!("[[ $v =~ {classes} ]]")),
            (
                "counted",
                "[[ $v =~ ^(([[:alnum:]]{1,255}){1,255}){1,255}$ ]]".into(),
            ),
        ] {
            for text in [&many, &few] {
                let error = bashkit::Bash::new()
                    .exec(&format!("v={text}; {test}"))
                    .await
                    .expect_err(what);
                assert!(
                    error.to_string().contains(if what == "counted" {
                        "needs more than"
                    } else {
                        "too many character classes in a pattern"
                    }),
                    "{what}: {error}"
                );
            }
        }

        // These take long, and end at the time limit: thousands of small
        // patterns, and a search without a regex, which would be too large.
        let patterns: String = (0..50_000).map(|i| format!("+([[:lower:]]{i})|")).collect();
        let classes = "[[:alnum:]]".repeat(100);
        for test in [
            format!("case $v in {patterns}x) ;; esac"),
            format!("x=${{v##*{classes}0}}"),
            format!("x=${{v#*{classes}0}}"),
            format!("x=${{v%%{classes}0*}}"),
            format!("x=${{v/*{classes}0/}}"),
        ] {
            let start = Instant::now();
            let error = bashkit::Bash::builder()
                .limits(bashkit::ExecutionLimits::new().timeout(Duration::from_millis(300)))
                .build()
                .exec(&format!("shopt -s extglob; v={many}; {test}"))
                .await
                .unwrap_err();
            let what = &test[..30];
            assert!(error.to_string().contains("timeout"), "{what}: {error}");
            assert!(start.elapsed() < Duration::from_secs(3), "{what}");
        }
    });
}
