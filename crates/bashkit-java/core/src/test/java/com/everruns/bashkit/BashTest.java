package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.roastedroot.zerofs.Configuration;
import io.roastedroot.zerofs.ZeroFs;
import java.nio.file.FileSystem;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.time.Year;
import java.util.List;
import org.junit.jupiter.api.Test;

class BashTest {

    private static void expect(ExecResult got, int exitCode, String stdout) {
        assertEquals(exitCode, got.exitCode(), () -> "unexpected exit code: " + got);
        assertEquals(stdout, got.stdout(), () -> "unexpected stdout: " + got);
    }

    private static void expect(Bash bash, String script, String stdout) {
        expect(bash.exec(script), 0, stdout);
    }

    @Test
    void echo() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "echo hello", "hello\n");
        }
    }

    @Test
    void everyProfile() {
        for (ExecutionProfile profile : ExecutionProfile.values()) {
            try (var bash = Bash.builder().profile(profile).build()) {
                expect(bash, "echo " + profile, profile + "\n");
            }
        }
    }

    @Test
    void pipeline() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "printf 'b\\na\\n' | sort | head -n 1", "a\n");
        }
    }

    @Test
    void statePersistsAcrossCalls() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "export X=1; greet() { echo \"hi $1\"; }", "");
            expect(bash, "mkdir -p /tmp/d && cd /tmp/d && echo hi > f", "");
            expect(bash, "echo $X; greet bob; pwd; cat f", "1\nhi bob\n/tmp/d\nhi\n");
        }
    }

    @Test
    void exitCodeAndStderr() {
        try (var bash = Bash.builder().build()) {
            expect(bash.exec("exit 3"), 3, "");
            var got = bash.exec("echo oops >&2");
            expect(got, 0, "");
            assertEquals("oops\n", got.stderr());
        }
    }

    @Test
    void textTools() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "printf '1 2\\n3 4\\n' | awk '{ s += $2 } END { print s }'", "6\n");
            expect(bash, "echo hello | sed -E 's/l+/L/'", "heLo\n");
            expect(bash, "echo '{\"a\":1}' | jq .a", "1\n");
            expect(bash, "echo '{}' | jq -r '.a.b // \"dflt\"'", "dflt\n");
            expect(bash, "jq -n --arg v x '$v'", "\"x\"\n");
            expect(bash, "a=(x y z); [[ ${#a[@]} -eq 3 ]] && echo ${a[1]}", "y\n");
        }
    }

    @Test
    void clock() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "date -u +%Y", Year.now().getValue() + "\n");
        }
    }

    @Test
    void timezones() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "TZ=America/New_York date -d @0 '+%H %Z'", "19 EST\n");
            expect(bash, "TZ=Europe/Rome date -d @1782864000 '+%F %H %Z'", "2026-07-01 02 CEST\n");
        }
    }

    @Test
    void namedPipes() {
        try (var bash = Bash.builder().build()) {
            expect(bash, "mkfifo /tmp/p && test -p /tmp/p && ls -l /tmp/p | cut -c1", "p\n");
            expect(bash, "echo hello > /tmp/p && cat /tmp/p", "hello\n");
            expect(bash.exec("mkfifo /tmp/p"), 1, "");
            expect(bash, "mv /tmp/p /tmp/q && test -p /tmp/q && echo fifo", "fifo\n");
            byte[] snapshot = bash.snapshot();
            expect(bash, "rm /tmp/q && echo plain > /tmp/q; test -p /tmp/q || echo file", "file\n");
            bash.restoreSnapshot(snapshot);
            expect(bash, "test -p /tmp/q && echo fifo", "fifo\n");
        }
    }

    @Test
    void timeoutCutsSleep() {
        try (var bash = Bash.builder().timeout(Duration.ofSeconds(1)).build()) {
            long t0 = System.nanoTime();
            var got = bash.exec("sleep 10; echo done");
            long ms = (System.nanoTime() - t0) / 1_000_000;
            assertNotEquals(0, got.exitCode(), got::toString);
            assertTrue(ms < 5000, "took " + ms + " ms");
            expect(bash, "echo still alive", "still alive\n");
        }
    }

    @Test
    void config() {
        try (var bash =
                Bash.builder()
                        .env("GREETING", "ciao")
                        .username("andrea")
                        .hostname("box")
                        .cwd("/tmp")
                        .build()) {
            expect(
                    bash,
                    "echo $GREETING $(whoami) $(hostname) $(pwd) $HOME",
                    "ciao andrea box /tmp /home/andrea\n");
        }
    }

    @Test
    void maxCommands() {
        try (var bash =
                Bash.builder().limits(Limits.builder().maxLoopIterations(5).build()).build()) {
            var got = bash.exec("for i in $(seq 1 100); do echo $i; done");
            assertNotEquals(0, got.exitCode(), got::toString);
        }
    }

    @Test
    void commandsNarrowTheShell() {
        try (var bash = Bash.builder().commands("echo").build()) {
            var names = bash.builtinNames();
            assertTrue(names.contains("echo"), names::toString);
            assertFalse(names.contains("ls") || names.contains("cd"), names::toString);
            expect(bash, "echo hi", "hi\n");
            assertEquals(127, bash.exec("ls /").exitCode());
        }
        try (var bash = Bash.builder().commands("*", "node").build()) {
            var names = bash.builtinNames();
            for (String present : List.of("ls", "node", "ts", "deno", "bun", "typescript")) {
                assertTrue(names.contains(present), present);
            }
            for (String absent : List.of("python", "python3", "git")) {
                assertFalse(names.contains(absent), absent);
            }
            expect(bash, "node -e 'console.log(1)'", "1\n");
        }
        try (var bash = Bash.builder().build()) {
            assertFalse(bash.builtinNames().contains("git"));
            assertFalse(bash.builtinNames().contains("python3"));
        }
    }

    @Test
    void limitGroups() {
        String loop = "for i in $(seq 1 3000); do :; done; echo done";
        try (var bash = Bash.builder().build()) {
            expect(bash, loop, "done\n");
        }
        try (var bash = Bash.builder().profile(ExecutionProfile.HARDENED).build()) {
            assertNotEquals(0, bash.exec(loop).exitCode());
        }
        try (var bash = Bash.builder().limits(Limits.builder().maxExecCalls(2).build()).build()) {
            expect(bash, "echo 1", "1\n");
            expect(bash, "echo 2", "2\n");
            var got = bash.exec("echo 3");
            assertNotEquals(0, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("exec"), got::toString);
        }
        try (var bash =
                Bash.builder().limits(Limits.builder().maxVariableCount(5).build()).build()) {
            var got = bash.exec("for i in $(seq 1 20); do eval \"v$i=1\"; done; echo $v20");
            assertNotEquals("1\n", got.stdout(), got::toString);
        }
        try (var bash =
                Bash.builder()
                        .commands("*", "python")
                        .limits(Limits.builder().pythonMaxDuration(Duration.ofMillis(200)).build())
                        .build()) {
            var got = bash.exec("python3 -c 'while True: pass'");
            assertNotEquals(0, got.exitCode(), got::toString);
        }
        try (var bash =
                Bash.builder()
                        .commands("*", "typescript")
                        .limits(Limits.builder().typescriptMaxAllocations(10).build())
                        .build()) {
            var got =
                    bash.exec(
                            "node -e 'const a = []; for (let i = 0; i < 1000; i++) a.push({i});'");
            assertNotEquals(0, got.exitCode(), got::toString);
        }
    }

    @Test
    void independentShells() {
        try (var a = Bash.builder().build();
                var b = Bash.builder().build()) {
            expect(a, "export X=a; echo a > /tmp/f", "");
            expect(b, "echo \"[$X]\"; ls /tmp", "[]\n");
            expect(a, "echo \"[$X]\"", "[a]\n");
        }
    }

    @Test
    void python() throws Exception {
        try (var bash = Bash.builder().commands("*", "python").build()) {
            expect(bash, "python3 -c 'print(6 * 7)'", "42\n");
            expect(
                    bash,
                    "echo 'x' > /tmp/in && python3 -c \"from pathlib import Path;"
                            + " print(Path('/tmp/in').read_text().strip() * 3)\"",
                    "xxx\n");
            expect(
                    bash,
                    "mkdir /tmp/d && touch /tmp/d/b /tmp/d/a && python3 -c \"from pathlib import"
                            + " Path; print(sorted([p.name for p in Path('/tmp/d').iterdir()]))\"",
                    "['a', 'b']\n");
        }
        try (var bash =
                Bash.builder()
                        .commands("*", "python")
                        .limits(Limits.builder().pythonMaxMemory(1 << 20).build())
                        .build()) {
            Files.write(bash.root().resolve("tmp/big"), new byte[4 << 20]);
            var got =
                    bash.exec(
                            "python3 -c \"from pathlib import Path;"
                                    + " print(len(Path('/tmp/big').read_bytes()))\"");
            assertNotEquals(0, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("exceeds the runtime memory limit"), got::toString);
        }
    }

    @Test
    void typeScript() {
        try (var bash = Bash.builder().commands("*", "typescript").build()) {
            expect(bash, "node -e 'console.log(6 * 7)'", "42\n");
        }
    }

    @Test
    void git() {
        try (var bash = Bash.builder().commands("*", "git").build()) {
            expect(
                    bash.exec(
                            "mkdir /repo && cd /repo && git init -q"
                                    + " && git config user.name A && git config user.email a@b.c"
                                    + " && echo hi > a.txt && git add a.txt"
                                    + " && git commit -q -m first > /dev/null"),
                    0,
                    "");
            expect(bash, "git log --format='%an %s'", "A first\n");
        }
    }

    @Test
    void optionalFeaturesAreOptIn() {
        try (var bash = Bash.builder().build()) {
            assertNotEquals(0, bash.exec("python3 -c 'print(1)'").exitCode());
        }
    }

    @Test
    void filesAreSharedWithJava() throws Exception {
        try (var bash = Bash.builder().build()) {
            Files.writeString(bash.root().resolve("tmp/in.txt"), "from java\n");
            expect(bash, "cat /tmp/in.txt | tr a-z A-Z > /tmp/out.txt", "");
            assertEquals("FROM JAVA\n", Files.readString(bash.root().resolve("tmp/out.txt")));
        }
    }

    @Test
    void filesystemOperations() {
        try (var bash = Bash.builder().build()) {
            expect(
                    bash,
                    "mkdir -p /w/a/b && echo 1 > /w/a/b/f && cp /w/a/b/f /w/g && mv /w/g /w/h &&"
                            + " cat /w/h",
                    "1\n");
            expect(bash, "ln -s /w/h /w/link && cat /w/link && ls /w", "1\na\nh\nlink\n");
            expect(bash, "ln -s /w/h /w/a/up && cat /w/a/up && readlink /w/a/up", "1\n../h\n");
            expect(bash, "echo more >> /w/h && wc -l < /w/h", "2\n");
            expect(
                    bash,
                    "printf '#!/bin/bash\\necho run\\n' > /w/s.sh && chmod +x /w/s.sh && /w/s.sh",
                    "run\n");
            expect(bash, "touch /w/h && test -f /w/h && rm -r /w/a && ls /w", "h\nlink\ns.sh\n");
            expect(bash, "echo gone > /dev/null; echo ok", "ok\n");
        }
    }

    @Test
    void callerSuppliedFileSystem() throws Exception {
        try (FileSystem fs =
                ZeroFs.newFileSystem(
                        Configuration.unix().toBuilder().setAttributeViews("unix").build())) {
            Path root = fs.getPath("/");
            try (var bash = Bash.builder().fileSystem(root).build()) {
                expect(bash, "echo kept > /tmp/f", "");
            }
            assertEquals("kept\n", Files.readString(root.resolve("tmp/f")));
            try (var bash = Bash.builder().fileSystem(root).build()) {
                expect(bash, "cat /tmp/f", "kept\n");
            }
        }
    }

    @Test
    void usernameStaysUnderTheRoot() throws Exception {
        try (FileSystem fs =
                ZeroFs.newFileSystem(
                        Configuration.unix().toBuilder().setAttributeViews("unix").build())) {
            Path root = Files.createDirectories(fs.getPath("/sandbox"));
            assertThrows(
                    IllegalArgumentException.class,
                    () -> Bash.builder().fileSystem(root).username("../../escape").build());
            assertFalse(Files.exists(fs.getPath("/escape")));
        }
    }

    @Test
    void aTrapAbortsTheShell() {
        // Endive reports a stack overflow inside the guest as a trap.
        try (var bash =
                Bash.builder()
                        .beforeExec(
                                in -> {
                                    throw new StackOverflowError();
                                })
                        .build()) {
            var e = assertThrows(IllegalStateException.class, () -> bash.exec("echo hi"));
            assertTrue(e.getMessage().startsWith("Bashkit aborted"), e::getMessage);
            var again = assertThrows(IllegalStateException.class, () -> bash.exec("echo hi"));
            assertEquals(e.getMessage(), again.getMessage());
            assertThrows(IllegalStateException.class, bash::snapshot);
        }
    }

    @Test
    void snapshotRestoresStateAndFiles() throws Exception {
        try (var bash = Bash.builder().build()) {
            expect(
                    bash,
                    "x=42; mkdir -p /work; echo one > /work/f; echo old > /work/old; chmod +x"
                            + " /work/f",
                    "");
            byte[] snapshot = bash.snapshot();

            expect(bash, "x=0; echo two > /work/f; rm /work/old; echo new > /work/new", "");
            bash.restoreSnapshot(snapshot);

            expect(
                    bash,
                    "echo $x; cat /work/f /work/old; ls /work; test -x /work/f && echo exec",
                    "42\none\nold\nf\nold\nexec\n");
            assertFalse(Files.exists(bash.root().resolve("work/new")));
            assertEquals("one\n", Files.readString(bash.root().resolve("work/f"), UTF_8));

            try (var other = Bash.builder().build()) {
                other.restoreSnapshot(snapshot);
                expect(other, "echo $x; cat /work/f", "42\none\n");
            }
        }
    }

    @Test
    void invalidSnapshotLeavesFilesAlone() throws Exception {
        try (var bash = Bash.builder().build()) {
            expect(bash, "echo keep > /tmp/f", "");
            assertThrows(
                    IllegalArgumentException.class,
                    () -> bash.restoreSnapshot(new byte[] {1, 2, 3}));
            expect(bash, "cat /tmp/f", "keep\n");
        }
    }

    @Test
    void builtins() {
        try (var bash = Bash.builder().commands("*", "python", "typescript", "git").build()) {
            List<String> names = bash.builtinNames();
            for (String name : List.of("echo", "awk", "sed", "jq", "python3", "node", "git")) {
                assertTrue(names.contains(name), name + " missing from " + names);
            }
            assertNotEquals(0, bash.exec("curl -s https://example.com").exitCode());
        }
    }
}
