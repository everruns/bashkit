package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.PrintStream;
import java.nio.file.Files;
import java.time.Duration;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.Test;

class CommandTest {

    /** Prints its arguments, one per line. */
    private static final Command ARGS =
            c -> {
                for (String arg : c.args()) {
                    c.stdout().write((arg + "\n").getBytes(UTF_8));
                }
                return 0;
            };

    private static final Command CAT =
            c -> {
                c.stdin().transferTo(c.stdout());
                return 0;
            };

    private static String stdout(Bash bash, String script) {
        ExecResult result = bash.exec(script);
        assertEquals("", result.stderr());
        return result.stdout();
    }

    @Test
    void getsItsContextAndReturnsItsExitCode() {
        var seen = new AtomicReference<List<Object>>();
        Command command =
                c -> {
                    var env = Map.of("A", c.env().get("A"), "B", c.env().get("B"));
                    boolean hidden = c.env().containsKey("C");
                    seen.set(List.of(c.name(), c.args(), env, c.cwd(), hidden));
                    c.stdout().write("out\n".getBytes(UTF_8));
                    c.stderr().write("err\n".getBytes(UTF_8));
                    return 7;
                };
        try (var bash = Bash.builder().command("deploy", command).build()) {
            var result = bash.exec("export A=1; C=3; cd /tmp; B=2 deploy 'a b' '' é");
            assertEquals(7, result.exitCode());
            assertEquals("out\n", result.stdout());
            assertEquals("err\n", result.stderr());
        }
        assertEquals(
                List.of(
                        "deploy",
                        List.of("a b", "", "é"),
                        Map.of("A", "1", "B", "2"),
                        "/tmp",
                        false),
                seen.get());
    }

    @Test
    void isACommandLikeTheOthers() {
        try (var bash = Bash.builder().command("args", ARGS).command("copy", CAT).build()) {
            assertEquals(
                    "ok\n",
                    stdout(bash, "type args >/dev/null && which args >/dev/null && echo ok"));
            assertEquals("a\nb\n", stdout(bash, "printf '%s\\n' b a | xargs args | sort"));
            assertEquals("1\n2\n3\n", stdout(bash, "for i in 1 2 3; do args $i; done"));
            assertEquals("[x]\n", stdout(bash, "echo \"[$(args x)]\""));
            assertEquals("x\n", stdout(bash, "args x > /tmp/f; copy < /tmp/f"));
            assertEquals("hi\n", stdout(bash, "copy <<< hi"));
            assertEquals("1\n2\n", stdout(bash, "seq 2 | copy | copy | copy"));
            assertEquals("", stdout(bash, "copy < /dev/null"));
        }
    }

    @Test
    void outputPassesWhileTheCommandRuns() throws Exception {
        var seen = new CountDownLatch(1);
        Command producer =
                c -> {
                    c.stdout().write("first\n".getBytes(UTF_8));
                    // The next stage has the line before this one ends.
                    return seen.await(20, TimeUnit.SECONDS) ? 0 : 1;
                };
        Command consumer =
                c -> {
                    var in = new BufferedReader(new InputStreamReader(c.stdin(), UTF_8));
                    String line = in.readLine();
                    seen.countDown();
                    new PrintStream(c.stdout(), true).print(line + in.readLine() + "\n");
                    return 0;
                };
        try (var bash =
                Bash.builder().command("produce", producer).command("consume", consumer).build()) {
            assertEquals(
                    "firstnull\n0 0\n", stdout(bash, "produce | consume; echo ${PIPESTATUS[@]}"));
        }
    }

    @Test
    void stopsWhenItsReaderLeaves() throws Exception {
        var ended = new CountDownLatch(1);
        var lines = new AtomicInteger();
        Command endless =
                c -> {
                    try {
                        while (true) {
                            c.stdout().write("line\n".getBytes(UTF_8));
                            lines.incrementAndGet();
                        }
                    } catch (IOException e) {
                        ended.countDown();
                        throw e;
                    }
                };
        try (var bash = Bash.builder().command("endless", endless).build()) {
            assertEquals("line\nline\n", stdout(bash, "endless | head -2"));
            assertTrue(ended.await(10, TimeUnit.SECONDS));
            assertTrue(lines.get() < 20_000, lines + " lines");
        }
    }

    @Test
    void takesInputOnlyAsItReads() throws IOException {
        Command first =
                c -> {
                    c.stdout().write(c.stdin().read());
                    c.stdout().write('\n');
                    return 0;
                };
        try (var bash = Bash.builder().command("first", first).command("copy", CAT).build()) {
            assertEquals("y\n", stdout(bash, "yes | first"));
            // Several megabytes in both directions, binary included.
            byte[] data = new byte[3_000_000];
            new Random(1).nextBytes(data);
            Files.write(bash.root().resolve("tmp/in"), data);
            assertEquals(
                    "3000000\nsame\n",
                    stdout(
                            bash,
                            "copy < /tmp/in > /tmp/out;"
                                    + " wc -c < /tmp/out; cmp /tmp/in /tmp/out && echo same"));
        }
    }

    @Test
    void writesAndEndsWhileOneOfItsThreadsReads() {
        Command bridge =
                c -> {
                    var pump =
                            new Thread(
                                    () -> {
                                        try {
                                            c.stdin().transferTo(OutputStream.nullOutputStream());
                                        } catch (IOException e) {
                                            // The command has ended.
                                        }
                                    });
                    pump.setDaemon(true);
                    pump.start();
                    Thread.sleep(50);
                    c.stdout().write("answer\n".getBytes(UTF_8));
                    return 3;
                };
        var start = System.nanoTime();
        var seen = new AtomicReference<Duration>();
        Command stamp =
                c -> {
                    c.stdin().readAllBytes();
                    seen.set(Duration.ofNanos(System.nanoTime() - start));
                    return 0;
                };
        try (var bash = Bash.builder().command("bridge", bridge).command("stamp", stamp).build()) {
            // The pipeline lasts as long as sleep, which never writes.
            assertEquals(
                    "0 3 0\n",
                    stdout(bash, "{ sleep 4; } | bridge | stamp; echo ${PIPESTATUS[@]}"));
        }
        assertTrue(seen.get().toMillis() < 3000, "the last stage ended after " + seen.get());
    }

    @Test
    void aSlowCommandDoesNotHoldUpOtherStages() {
        Command slow =
                c -> {
                    Thread.sleep(1500);
                    return 0;
                };
        try (var bash = Bash.builder().command("slow", slow).build()) {
            // 200 turns of another job; one long wait in Java for each would add up.
            assertEquals(
                    "200\n",
                    stdout(
                            bash,
                            "slow & for i in {1..200}; do echo $i | cat > /tmp/n; done;"
                                    + " cat /tmp/n; wait"));
        }
    }

    @Test
    void aFailureShowsNoDetails() {
        Command failing =
                c -> {
                    c.stdout().write("partial\n".getBytes(UTF_8));
                    throw new IllegalStateException("token=hunter2");
                };
        Command error =
                c -> {
                    throw new StackOverflowError("token=hunter2");
                };
        try (var bash = Bash.builder().command("failing", failing).command("err", error).build()) {
            var result = bash.exec("failing");
            assertEquals(1, result.exitCode());
            assertEquals("partial\n", result.stdout());
            assertEquals("failing: command failed\n", result.stderr());
            assertEquals("err: command failed\n", bash.exec("err").stderr());
            assertEquals("ok\n", stdout(bash, "echo ok"));
        }
    }

    @Test
    void theTimeoutStopsIt() throws Exception {
        var interrupted = new CountDownLatch(1);
        Command stuck =
                c -> {
                    try {
                        Thread.sleep(60_000);
                    } catch (InterruptedException e) {
                        interrupted.countDown();
                        throw e;
                    }
                    return 0;
                };
        try (var bash =
                Bash.builder().command("stuck", stuck).timeout(Duration.ofMillis(300)).build()) {
            long start = System.nanoTime();
            var result = bash.exec("stuck; echo after");
            assertFalse(result.stdout().contains("after"));
            assertTrue(Duration.ofNanos(System.nanoTime() - start).toSeconds() < 10);
            assertTrue(interrupted.await(10, TimeUnit.SECONDS));
            assertEquals("ok\n", stdout(bash, "echo ok"));
        }
    }

    @Test
    void timeoutBuiltinStopsIt() throws Exception {
        var interrupted = new CountDownLatch(1);
        Command stuck =
                c -> {
                    try {
                        c.stdin().read();
                        return sleepForever();
                    } catch (InterruptedException e) {
                        interrupted.countDown();
                        throw e;
                    }
                };
        try (var bash = Bash.builder().command("stuck", stuck).build()) {
            assertEquals("124\n", stdout(bash, "timeout 0.3 stuck < /dev/null; echo $?"));
            assertTrue(interrupted.await(10, TimeUnit.SECONDS));
        }
    }

    private static int sleepForever() throws InterruptedException {
        Thread.sleep(60_000);
        return 0;
    }

    @Test
    void outputCountsAgainstTheLimits() {
        Command flood =
                c -> {
                    byte[] block = new byte[8192];
                    while (true) {
                        c.stdout().write(block);
                    }
                };
        var limits = Limits.builder().maxStdoutBytes(10_000).build();
        try (var bash =
                Bash.builder()
                        .command("flood", flood)
                        .limits(limits)
                        .timeout(Duration.ofSeconds(20))
                        .build()) {
            var result = bash.exec("flood");
            assertTrue(result.stdout().length() <= 10_000, "" + result.stdout().length());
            assertEquals("ok\n", bash.exec("echo ok").stdout());
        }
    }

    @Test
    void replacesABuiltinAndIgnoresTheAllowlist() {
        try (var bash =
                Bash.builder().commands("echo").command("cat", ARGS).command("x", ARGS).build()) {
            assertEquals("one\ntwo\n", stdout(bash, "cat one; x two"));
            assertEquals(127, bash.exec("ls").exitCode());
        }
    }

    @Test
    void cannotCallBackIntoItsShell() {
        var shell = new AtomicReference<Bash>();
        var error = new AtomicReference<Exception>();
        Command nested =
                c -> {
                    error.set(
                            assertThrows(
                                    IllegalStateException.class,
                                    () -> shell.get().exec("echo no")));
                    return 0;
                };
        try (var bash = Bash.builder().command("nested", nested).build()) {
            shell.set(bash);
            assertEquals(0, bash.exec("nested").exitCode());
            assertEquals("ok\n", stdout(bash, "echo ok"));
        }
        assertTrue(error.get() instanceof IllegalStateException);
    }

    @Test
    void sharesTheFiles() {
        var shell = new AtomicReference<Bash>();
        Command read =
                c -> {
                    Files.copy(shell.get().root().resolve(c.args().get(0)), c.stdout());
                    return 0;
                };
        try (var bash = Bash.builder().command("read-file", read).build()) {
            shell.set(bash);
            assertEquals("data\n", stdout(bash, "echo data > /tmp/f; read-file tmp/f"));
        }
    }

    @Test
    void aBackgroundCommandDoesNotOutliveTheExec() throws Exception {
        var ended = new CountDownLatch(1);
        Command stuck =
                c -> {
                    try {
                        return sleepForever();
                    } finally {
                        ended.countDown();
                    }
                };
        try (var bash =
                Bash.builder().command("stuck", stuck).timeout(Duration.ofSeconds(1)).build()) {
            bash.exec("stuck & echo started");
            assertTrue(ended.await(10, TimeUnit.SECONDS));
        }
    }

    @Test
    void refusesNamesThatNoScriptCanCall() {
        for (String name : List.of("", "a b", "a/b", "a\n", "\u007f")) {
            assertThrows(
                    IllegalArgumentException.class, () -> Bash.builder().command(name, ARGS), name);
        }
        assertThrows(NullPointerException.class, () -> Bash.builder().command("x", null));
    }
}
