package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.AfterAll;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;

class HookTest {

    private static HttpServer server;
    private static String url;

    @BeforeAll
    static void start() throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext(
                "/",
                ex -> {
                    byte[] body = (ex.getRequestURI().getPath() + "\n").getBytes(UTF_8);
                    ex.sendResponseHeaders(200, body.length);
                    try (var out = ex.getResponseBody()) {
                        out.write(body);
                    }
                });
        server.start();
        url = "http://127.0.0.1:" + server.getAddress().getPort();
    }

    @AfterAll
    static void stop() {
        server.stop(0);
    }

    @Test
    void beforeHttpRewritesAndCancels() {
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full(url + "/allowed").withPrivateIps())
                        .allow(HttpAccess.full(url + "/old").withPrivateIps())
                        .beforeHttp(
                                req ->
                                        req.url().endsWith("/blocked")
                                                ? Hook.cancel("blocked by a hook")
                                                : Hook.proceed(
                                                        req.withUrl(
                                                                req.url()
                                                                        .replace("/old", "/allowed")
                                                                        .replace(
                                                                                "/unlisted",
                                                                                "/allowed")
                                                                        .replace(
                                                                                "/allowed/escape",
                                                                                "/elsewhere"))))
                        .build()) {
            var got = bash.exec("curl -s " + url + "/old");
            assertEquals("/allowed\n", got.stdout(), got::toString);
            // As in Bashkit, the URL is checked before the hook too.
            got = bash.exec("curl -s " + url + "/unlisted");
            assertEquals(7, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("not in allowlist"), got::toString);
            // Granted, but cancelled by the hook before it is sent.
            got = bash.exec("curl -s " + url + "/allowed/blocked");
            assertEquals(1, got.exitCode(), got::toString);
            assertEquals("", got.stdout(), got::toString);
            // The policy checks the URL the hook produced.
            got = bash.exec("curl -s " + url + "/allowed/escape");
            assertEquals(7, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("access denied"), got::toString);
        }
    }

    @Test
    void beforeToolBlocksRm() throws IOException {
        try (var bash =
                Bash.builder()
                        .beforeTool(
                                tool ->
                                        tool.name().equals("rm")
                                                ? Hook.cancel("no rm")
                                                : Hook.proceed(tool))
                        .build()) {
            var got = bash.exec("echo x > /tmp/f; rm /tmp/f");
            assertEquals(1, got.exitCode(), got::toString);
            assertTrue(Files.exists(bash.root().resolve("tmp/f")));
        }
    }

    @Test
    void afterExecSeesAndChangesOutput() {
        List<String> seen = new ArrayList<>();
        try (var bash =
                Bash.builder()
                        .afterExec(
                                out -> {
                                    seen.add(out.script() + " -> " + out.stdout());
                                    return Hook.proceed(out.withStdout(out.stdout().toUpperCase()));
                                })
                        .build()) {
            assertEquals("HI\n", bash.exec("echo hi").stdout());
            assertEquals(List.of("echo hi -> hi\n"), seen);
        }
    }

    @Test
    void hooksCannotCallBack() {
        var error = new AtomicReference<Exception>();
        var holder = new AtomicReference<Bash>();
        try (var bash =
                Bash.builder()
                        .beforeExec(
                                in -> {
                                    try {
                                        holder.get().exec("echo nested");
                                    } catch (IllegalStateException e) {
                                        error.set(e);
                                    }
                                    return Hook.proceed(in);
                                })
                        .build()) {
            holder.set(bash);
            assertEquals("ok\n", bash.exec("echo ok").stdout());
            assertTrue(error.get() instanceof IllegalStateException);
        }
    }

    @Test
    void brokenHooksCancelAndTheShellLivesOn() {
        List<Hook<String>> broken =
                List.of(
                        in -> {
                            throw new AssertionError("boom");
                        },
                        in -> null,
                        in -> Hook.proceed(null));
        for (Hook<String> hook : broken) {
            var calls = new AtomicInteger();
            try (var bash =
                    Bash.builder()
                            .beforeExec(
                                    in ->
                                            calls.getAndIncrement() == 0
                                                    ? hook.apply(in)
                                                    : Hook.proceed(in))
                            .build()) {
                var got = bash.exec("echo hi");
                assertEquals(1, got.exitCode(), got::toString);
                assertEquals("", got.stdout(), got::toString);
                assertEquals("ok\n", bash.exec("echo ok").stdout());
            }
        }
    }

    @Test
    void hookFailureDetailsStayOnTheHost() {
        var calls = new AtomicInteger();
        try (var bash =
                Bash.builder()
                        .beforeExec(
                                in -> {
                                    if (calls.getAndIncrement() == 0) {
                                        throw new IllegalStateException(
                                                "token=s3cr3t /etc/host-path");
                                    }
                                    return Hook.proceed(in);
                                })
                        .build()) {
            var got = bash.exec("echo hi");
            assertEquals(1, got.exitCode(), got::toString);
            String seen = got.stdout() + got.stderr();
            assertFalse(seen.contains("s3cr3t"), seen);
            assertFalse(seen.contains("host-path"), seen);
            assertFalse(seen.contains("IllegalStateException"), seen);
            assertEquals("ok\n", bash.exec("echo ok").stdout());
        }
        // The reason the guest gets back is fixed, whatever the exception says.
        var hooks = new Hooks();
        hooks.beforeExec.add(
                in -> {
                    throw new IllegalStateException("token=s3cr3t");
                });
        var in =
                new Wire.Reader(
                        hooks.call(
                                new Wire.Writer().str("before_exec").str("echo hi").toByteArray()));
        assertTrue(in.bool(), "cancelled");
        assertEquals("hook failed", in.str());
    }

    @Test
    void unknownHookPointCancelsOnlyThatEvent() {
        var reply = new Hooks().call(new Wire.Writer().str("before_teleport").toByteArray());
        var in = new Wire.Reader(reply);
        assertTrue(in.bool(), "cancelled");
        assertEquals("hook request not understood", in.str());
        var truncated = new Hooks().call(new Wire.Writer().str("before_exec").toByteArray());
        assertTrue(new Wire.Reader(truncated).bool(), "cancelled");
    }

    @Test
    void brokenHttpHookFailsTheRequest() {
        var calls = new AtomicInteger();
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full(url).withPrivateIps())
                        .beforeHttp(
                                req ->
                                        Hook.proceed(
                                                calls.getAndIncrement() == 0
                                                        ? req.withUrl(null)
                                                        : req))
                        .build()) {
            var got = bash.exec("curl -s " + url + "/x");
            assertEquals(1, got.exitCode(), got::toString);
            assertEquals("/x\n", bash.exec("curl -s " + url + "/x").stdout());
        }
    }

    @Test
    void onExitCanBeCancelled() {
        try (var bash = Bash.builder().onExit(exit -> Hook.cancel("keep going")).build()) {
            var got = bash.exec("echo before\nexit 3\necho after");
            assertEquals("before\nafter\n", got.stdout(), got::toString);
        }
        try (var bash = Bash.builder().onExit(code -> Hook.proceed(code + 1)).build()) {
            assertEquals(4, bash.exec("exit 3").exitCode());
        }
    }
}
