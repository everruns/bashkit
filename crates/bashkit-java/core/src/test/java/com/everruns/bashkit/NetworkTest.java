package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.everruns.bashkit.HttpTransport.Failure;
import com.everruns.bashkit.HttpTransport.Failure.Kind;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.nio.file.Files;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicReference;
import java.util.zip.GZIPOutputStream;
import org.junit.jupiter.api.AfterAll;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;

class NetworkTest {

    private static HttpServer server;
    private static String url;

    @BeforeAll
    static void start() throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.setExecutor(Executors.newCachedThreadPool());
        server.createContext("/hello", ex -> reply(ex, 200, "hello\n".getBytes(UTF_8)));
        server.createContext(
                "/echo",
                ex -> {
                    String body = new String(ex.getRequestBody().readAllBytes(), UTF_8);
                    String test = ex.getRequestHeaders().getFirst("X-Test");
                    reply(
                            ex,
                            200,
                            (ex.getRequestMethod() + " " + body + " " + test).getBytes(UTF_8));
                });
        server.createContext(
                "/redirect",
                ex -> {
                    ex.getResponseHeaders().add("Location", "/hello");
                    reply(ex, 302, new byte[0]);
                });
        server.createContext("/missing", ex -> reply(ex, 404, "nope\n".getBytes(UTF_8)));
        server.createContext(
                "/gzip",
                ex -> {
                    var out = new ByteArrayOutputStream();
                    try (var gzip = new GZIPOutputStream(out)) {
                        gzip.write("zipped\n".getBytes(UTF_8));
                    }
                    ex.getResponseHeaders().add("Content-Encoding", "gzip");
                    reply(ex, 200, out.toByteArray());
                });
        server.createContext("/big", ex -> reply(ex, 200, new byte[11 * 1024 * 1024]));
        server.createContext(
                "/slow",
                ex -> {
                    try {
                        Thread.sleep(3000);
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                    reply(ex, 200, "late\n".getBytes(UTF_8));
                });
        server.start();
        url = "http://127.0.0.1:" + server.getAddress().getPort();
    }

    @AfterAll
    static void stop() {
        server.stop(0);
    }

    private static void reply(HttpExchange ex, int status, byte[] body) throws IOException {
        ex.sendResponseHeaders(status, body.length == 0 ? -1 : body.length);
        try (var out = ex.getResponseBody()) {
            out.write(body);
        }
    }

    private static Bash bash() {
        return Bash.builder().allow(HttpAccess.full("*").withPrivateIps()).build();
    }

    private static void expect(ExecResult got, int exitCode, String stdout) {
        assertEquals(exitCode, got.exitCode(), got::toString);
        assertEquals(stdout, got.stdout(), got::toString);
    }

    @Test
    void curl() throws Exception {
        try (var bash = bash()) {
            expect(bash.exec("curl -s " + url + "/hello"), 0, "hello\n");
            expect(
                    bash.exec("curl -s -X POST -d a=1 -H 'X-Test: yes' " + url + "/echo"),
                    0,
                    "POST a=1 yes");
            expect(bash.exec("curl -s -o /tmp/h " + url + "/hello && cat /tmp/h"), 0, "hello\n");
            assertEquals("hello\n", Files.readString(bash.root().resolve("tmp/h")));
            expect(bash.exec("curl -s -L " + url + "/redirect"), 0, "hello\n");
            expect(
                    bash.exec("curl -s -S -L -o /tmp/r " + url + "/redirect && cat /tmp/r"),
                    0,
                    "hello\n");
            assertTrue(
                    bash.exec("curl -s -I " + url + "/hello").stdout().startsWith("HTTP/1.1 200"));
            expect(bash.exec("curl -s -f " + url + "/missing"), 22, "");
            expect(bash.exec("curl -s --compressed " + url + "/gzip"), 0, "zipped\n");
            String multipart =
                    bash.exec("echo data > /tmp/f; curl -s -F up=@/tmp/f " + url + "/echo")
                            .stdout();
            assertTrue(multipart.contains("name=\"up\"") && multipart.contains("data"), multipart);
        }
    }

    @Test
    void wgetAndHttp() {
        try (var bash = bash()) {
            expect(bash.exec("wget -q -O /tmp/w " + url + "/hello && cat /tmp/w"), 0, "hello\n");
            expect(bash.exec("wget -q -O - " + url + "/hello"), 0, "hello\n");
            String json = bash.exec("http -b POST " + url + "/echo a=1").stdout();
            assertTrue(json.replaceAll("\\s", "").startsWith("POST{\"a\":\"1\"}"), json);
        }
    }

    @Test
    void failures() {
        try (var bash = bash()) {
            assertEquals(28, bash.exec("curl -s -m 1 " + url + "/slow").exitCode());
            assertEquals(63, bash.exec("curl -s " + url + "/big").exitCode());
            assertEquals(1, bash.exec("curl -s http://127.0.0.1:1/").exitCode());
        }
    }

    @Test
    void allowlist() {
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("https://example.com").withPrivateIps())
                        .build()) {
            var got = bash.exec("curl -s " + url + "/hello");
            assertEquals(7, got.exitCode(), got::toString);
            assertEquals(
                    "curl: network error: access denied: " + url + "/hello is not granted\n",
                    got.stderr());
        }
    }

    @Test
    void privateIpsAreBlockedByDefault() {
        try (var bash = Bash.builder().allow(HttpAccess.full("*")).build()) {
            var literal = bash.exec("curl -s " + url + "/hello");
            assertEquals(7, literal.exitCode(), literal::toString);
            assertEquals(
                    "curl: network error: access denied: 127.0.0.1 is a private IP\n",
                    literal.stderr());
            String byName = url.replace("127.0.0.1", "localhost") + "/hello";
            var got = bash.exec("curl -s " + byName);
            assertEquals(7, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("private IP"), got::toString);
        }
    }

    @Test
    void networkIsOptIn() {
        try (var bash = Bash.builder().build()) {
            var got = bash.exec("curl -s " + url + "/hello");
            assertTrue(got.stderr().contains("network access not configured"), got::toString);
        }
    }

    @Test
    void accessLevels() {
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.readOnly(url + "/hello").withPrivateIps())
                        .allow(HttpAccess.readWrite(url + "/echo").withPrivateIps())
                        .build()) {
            expect(bash.exec("curl -s " + url + "/hello"), 0, "hello\n");
            var got = bash.exec("curl -s -X POST -d a=1 " + url + "/hello");
            assertEquals(7, got.exitCode(), got::toString);
            assertEquals(
                    "curl: network error: access denied: POST is not granted for "
                            + url
                            + "/hello\n",
                    got.stderr());
            expect(bash.exec("curl -s -X POST -d a=1 " + url + "/echo"), 0, "POST a=1 null");
            assertEquals(7, bash.exec("curl -s -X DELETE " + url + "/echo").exitCode());
        }
    }

    @Test
    void pathPrefixes() {
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full(url + "/hello").withPrivateIps())
                        .allow(HttpAccess.full(url + "/redirect").withPrivateIps())
                        .build()) {
            expect(bash.exec("curl -s " + url + "/hello"), 0, "hello\n");
            assertEquals(7, bash.exec("curl -s " + url + "/hellox").exitCode());
            assertEquals(7, bash.exec("curl -s " + url + "/echo").exitCode());
            // The redirect target is checked again.
            assertEquals(0, bash.exec("curl -s -L " + url + "/redirect").exitCode());
            assertEquals(7, bash.exec("curl -s " + url + "/missing").exitCode());
        }
        try (var bash =
                Bash.builder().allow(HttpAccess.full(url + "/redirect").withPrivateIps()).build()) {
            var got = bash.exec("curl -s -L " + url + "/redirect");
            assertEquals(7, got.exitCode(), got::toString);
        }
    }

    @Test
    void wildcardHosts() {
        var seen = new AtomicReference<String>();
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("https://*.example.com"))
                        .httpTransport(
                                request -> {
                                    seen.set(request.url());
                                    return new HttpTransport.Response(
                                            200, List.of(), "ok\n".getBytes(UTF_8));
                                })
                        .build()) {
            expect(bash.exec("curl -s https://api.example.com/x"), 0, "ok\n");
            expect(bash.exec("curl -s https://a.b.example.com/x"), 0, "ok\n");
            assertEquals(7, bash.exec("curl -s https://example.com/x").exitCode());
            assertEquals(7, bash.exec("curl -s https://evilexample.com/x").exitCode());
            assertEquals(7, bash.exec("curl -s http://api.example.com/x").exitCode());
            assertEquals("https://a.b.example.com/x", seen.get());
        }
    }

    @Test
    void transportFailures() {
        var failure = new AtomicReference<IOException>();
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("https://example.com"))
                        .httpTransport(
                                request -> {
                                    throw failure.get();
                                })
                        .build()) {
            fails(bash, failure, new Failure(Kind.DENIED, "boom"), 7, "access denied: boom");
            fails(bash, failure, new Failure(Kind.TIMEOUT, "boom"), 28, "operation timed out");
            fails(
                    bash,
                    failure,
                    new Failure(Kind.TOO_LARGE, "boom"),
                    63,
                    "response too large: boom");
            fails(bash, failure, new IOException("boom"), 1, "boom");
        }
    }

    private static void fails(
            Bash bash,
            AtomicReference<IOException> failure,
            IOException e,
            int exitCode,
            String message) {
        failure.set(e);
        var got = bash.exec("curl -s https://example.com");
        assertEquals(exitCode, got.exitCode(), got::toString);
        assertEquals("curl: network error: " + message + "\n", got.stderr(), got::toString);
    }

    /** Bashkit never sends credentials to private IPs, so these use a public name. */
    private static final HttpTransport ECHO_AUTH =
            request ->
                    new HttpTransport.Response(
                            200,
                            List.of(),
                            (header(request, "Authorization")
                                            + " "
                                            + header(request, "X-Api-Key")
                                            + "\n")
                                    .getBytes(UTF_8));

    private static String header(HttpTransport.Request request, String name) {
        return request.headers().stream()
                .filter(h -> h.getKey().equalsIgnoreCase(name))
                .map(Map.Entry::getValue)
                .findFirst()
                .orElse(null);
    }

    @Test
    void credentials() {
        Map<String, String> secrets = Map.of("TOKEN", "s3cret", "KEY", "k3y");
        try (var bash =
                Bash.builder()
                        .allow(
                                HttpAccess.full("https://api.example.com/auth")
                                        .withCredential(Credential.bearer("TOKEN")))
                        .allow(
                                HttpAccess.full("https://api.example.com/other")
                                        .withCredential(Credential.header("X-Api-Key", "KEY")))
                        .httpTransport(ECHO_AUTH)
                        .secrets(secrets::get)
                        .build()) {
            expect(bash.exec("curl -s https://api.example.com/auth"), 0, "Bearer s3cret null\n");
            expect(
                    bash.exec(
                            "curl -s -H 'Authorization: Bearer forged'"
                                    + " https://api.example.com/auth"),
                    0,
                    "Bearer s3cret null\n");
            expect(bash.exec("curl -s https://api.example.com/other"), 0, "null k3y\n");
            expect(bash.exec("env | grep -c -e s3cret -e k3y"), 1, "0\n");
            assertFalse(bash.policy().toString().contains("s3cret"), bash.policy()::toString);
        }
        try (var bash =
                Bash.builder()
                        .allow(
                                HttpAccess.full("https://api.example.com/auth")
                                        .withCredential(
                                                Credential.bearer("TOKEN")
                                                        .withPlaceholder("API_TOKEN")))
                        .allow(HttpAccess.full("https://other.example.com"))
                        .httpTransport(ECHO_AUTH)
                        .secrets(secrets::get)
                        .build()) {
            String header = "-H \"Authorization: Bearer $API_TOKEN\" ";
            expect(
                    bash.exec("curl -s " + header + "https://api.example.com/auth"),
                    0,
                    "Bearer s3cret null\n");
            String other = bash.exec("curl -s " + header + "https://other.example.com").stdout();
            assertTrue(other.startsWith("Bearer bk_placeholder_"), other);
        }
        var noSecret =
                assertThrows(
                        IllegalArgumentException.class,
                        () ->
                                Bash.builder()
                                        .allow(
                                                HttpAccess.full("https://api.example.com")
                                                        .withCredential(Credential.bearer("NOPE")))
                                        .build());
        assertEquals("secret NOPE is not set", noSecret.getMessage());
        assertThrows(
                IllegalArgumentException.class,
                () ->
                        HttpAccess.full("https://*.example.com")
                                .withCredential(Credential.bearer("TOKEN")));
    }

    @Test
    void customTransport() {
        var seen = new AtomicReference<HttpTransport.Request>();
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("*"))
                        .httpTransport(
                                request -> {
                                    seen.set(request);
                                    return new HttpTransport.Response(
                                            201,
                                            List.of(Map.entry("x-mock", "1")),
                                            "mocked\n".getBytes(UTF_8));
                                })
                        .build()) {
            expect(
                    bash.exec("curl -s -X PUT -d body -H 'A: b' https://example.com/x"),
                    0,
                    "mocked\n");
            assertEquals("PUT", seen.get().method());
            assertEquals("https://example.com/x", seen.get().url());
            assertEquals("body", new String(seen.get().body(), UTF_8));
            assertTrue(
                    seen.get().headers().contains(Map.entry("A", "b")),
                    seen.get().headers()::toString);
        }
    }
}
