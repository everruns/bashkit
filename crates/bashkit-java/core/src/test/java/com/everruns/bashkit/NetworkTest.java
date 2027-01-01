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
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ProxySelector;
import java.nio.file.Files;
import java.time.Duration;
import java.util.ArrayList;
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

    /** The transport with made-up addresses, so that the tests need no DNS. */
    private static HttpTransport at(List<String> addresses, HttpTransport transport) {
        return new HttpTransport() {
            @Override
            public Response execute(Request request) throws IOException {
                return transport.execute(request);
            }

            @Override
            public List<InetAddress> resolve(String host) throws IOException {
                var found = new ArrayList<InetAddress>();
                for (String address : addresses) {
                    found.add(InetAddress.getByName(address));
                }
                return found;
            }
        };
    }

    private static HttpTransport publicly(HttpTransport transport) {
        return at(List.of("93.184.216.34"), transport);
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
                    "curl: network error: access denied: URL not in allowlist: " + url + "/hello\n",
                    got.stderr());
        }
    }

    @Test
    void privateIpsAreBlockedByDefault() {
        try (var bash = Bash.builder().allow(HttpAccess.full("*")).build()) {
            var literal = bash.exec("curl -s " + url + "/hello");
            assertEquals(7, literal.exitCode(), literal::toString);
            assertEquals(
                    "curl: network error: access denied: request to private/reserved IP"
                            + " 127.0.0.1 blocked (SSRF protection)\n",
                    literal.stderr());
            String byName = url.replace("127.0.0.1", "localhost") + "/hello";
            var got = bash.exec("curl -s " + byName);
            assertEquals(7, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("private IP"), got::toString);
        }
    }

    private static final List<String> PRIVATE =
            List.of(
                    "0.0.0.0",
                    "10.0.0.1",
                    "100.64.0.1",
                    "100.127.255.255",
                    "127.0.0.1",
                    "169.254.169.254",
                    "172.16.0.1",
                    "172.31.255.255",
                    "192.0.0.1",
                    "192.0.2.1",
                    "192.168.1.1",
                    "198.18.0.1",
                    "198.19.255.255",
                    "198.51.100.1",
                    "203.0.113.1",
                    "224.0.0.1",
                    "240.0.0.1",
                    "255.255.255.255",
                    "::",
                    "::1",
                    "::2",
                    "::127.0.0.1",
                    "::ffff:127.0.0.1",
                    "::ffff:0:7f00:1",
                    "64:ff9b::7f00:1",
                    "64:ff9b::a9fe:a9fe",
                    "64:ff9b:1::1",
                    "2002:7f00:1::",
                    "2002:a00:1::",
                    "100::1",
                    "2001::1",
                    "2001:2::1",
                    "2001:10::1",
                    "2001:20::1",
                    "2001:db8::1",
                    "3fff::1",
                    "5f00::1",
                    "fc00::1",
                    "fd12::1",
                    "fe80::1",
                    "fec0::1",
                    "ff02::1");

    private static final List<String> PUBLIC =
            List.of(
                    "1.1.1.1",
                    "8.8.8.8",
                    "100.63.255.255",
                    "100.128.0.0",
                    "172.15.255.255",
                    "172.32.0.0",
                    "192.0.1.1",
                    "192.0.3.1",
                    "198.17.255.255",
                    "198.20.0.0",
                    "223.255.255.255",
                    "::8.8.8.8",
                    "::ffff:8.8.8.8",
                    "64:ff9b::808:808",
                    "2002:808:808::",
                    "2001:30::1",
                    "2001:4860:4860::8888",
                    "2606:4700:4700::1111",
                    "3fff:1000::1",
                    "fbff::1");

    @Test
    void privateLiterals() {
        var addresses = new ArrayList<>(PRIVATE);
        addresses.addAll(PUBLIC);
        var script = new StringBuilder("for u in");
        for (String a : addresses) {
            script.append(" http://").append(a.contains(":") ? "[" + a + "]" : a).append('/');
        }
        script.append("; do curl -s -o /dev/null $u; echo $?; done");
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("*"))
                        .httpTransport(
                                request -> new HttpTransport.Response(200, List.of(), new byte[0]))
                        .build()) {
            String[] exitCodes = bash.exec(script.toString()).stdout().split("\n");
            for (int i = 0; i < addresses.size(); i++) {
                String a = addresses.get(i);
                boolean expected = i < PRIVATE.size();
                assertEquals(expected ? "7" : "0", exitCodes[i], a);
            }
        }
    }

    /** The transport only looks names up: the guest decides, for a custom one as well. */
    @Test
    void namesWithPrivateAddressesAreRefused() {
        var sent = new ArrayList<HttpTransport.Request>();
        HttpTransport transport =
                request -> {
                    sent.add(request);
                    return new HttpTransport.Response(200, List.of(), "ok\n".getBytes(UTF_8));
                };
        // A grant for private IPs elsewhere must not open this one.
        for (boolean other : new boolean[] {false, true}) {
            var addresses = new ArrayList<String>();
            var builder =
                    Bash.builder()
                            .allow(HttpAccess.full("https://api.example.com"))
                            .httpTransport(at(addresses, transport));
            if (other) {
                builder.allow(HttpAccess.full("http://10.0.0.1").withPrivateIps());
            }
            try (var bash = builder.build()) {
                for (String address : PRIVATE) {
                    addresses.clear();
                    addresses.addAll(List.of("1.1.1.1", address));
                    var got = bash.exec("curl -s https://api.example.com/x");
                    assertEquals(7, got.exitCode(), () -> address + ": " + got);
                    assertTrue(got.stderr().contains("resolves to private IP"), got::toString);
                }
                addresses.clear();
                var none = bash.exec("curl -sS https://api.example.com/x");
                assertTrue(none.stderr().contains("could not resolve host"), none::toString);
                assertTrue(sent.isEmpty());
                addresses.addAll(List.of("1.1.1.1", "2606:4700:4700::1111"));
                expect(bash.exec("curl -s https://api.example.com/x"), 0, "ok\n");
                assertEquals(2, sent.get(0).addresses().size());
                sent.clear();
            }
        }
    }

    @Test
    void onlyGrantedNamesAreLookedUp() {
        var asked = new ArrayList<String>();
        var transport =
                new HttpTransport() {
                    @Override
                    public Response execute(Request request) {
                        return new Response(200, List.of(), "ok\n".getBytes(UTF_8));
                    }

                    @Override
                    public List<InetAddress> resolve(String host) throws IOException {
                        asked.add(host);
                        return List.of(InetAddress.getByName("1.1.1.1"));
                    }
                };
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("https://*.example.com:8443/v1/"))
                        .httpTransport(transport)
                        .build()) {
            assertEquals(7, bash.exec("curl -s https://secret.example.org/").exitCode());
            assertEquals(7, bash.exec("curl -s https://a.example.com/v1/x").exitCode());
            assertEquals(List.of(), asked);
            expect(bash.exec("curl -s https://a.example.com:8443/v1/x"), 0, "ok\n");
            assertEquals(List.of("a.example.com"), asked);
        }
    }

    @Test
    void jvmProxySettingsAreIgnored() {
        var previous = ProxySelector.getDefault();
        ProxySelector.setDefault(ProxySelector.of(new InetSocketAddress("127.0.0.1", 1)));
        try (var bash = bash()) {
            expect(bash.exec("curl -s " + url + "/hello"), 0, "hello\n");
        } finally {
            ProxySelector.setDefault(previous);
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
                                publicly(
                                        request -> {
                                            seen.set(request.url());
                                            return new HttpTransport.Response(
                                                    200, List.of(), "ok\n".getBytes(UTF_8));
                                        }))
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
                                publicly(
                                        request -> {
                                            throw failure.get();
                                        }))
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

    @Test
    void missingTransportDeniesWithAStableMessage() {
        byte[] request =
                new Wire.Writer()
                        .str("GET")
                        .str("https://example.com")
                        .u32(0)
                        .bool(false)
                        .u64(1000)
                        .u64(0)
                        .u64(1024)
                        .bool(false)
                        .u32(0)
                        .toByteArray();
        var in = new Wire.Reader(HostCalls.http(null, request));
        assertEquals("denied", in.str());
        assertEquals("network access is not configured", in.str());
    }

    @Test
    void brokenTransportsFailTheRequest() {
        var transport = new AtomicReference<HttpTransport>();
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("https://example.com"))
                        .httpTransport(publicly(request -> transport.get().execute(request)))
                        .build()) {
            transport.set(request -> null);
            var got = bash.exec("curl -sS https://example.com");
            assertEquals(1, got.exitCode(), got::toString);
            assertEquals(
                    "curl: (1) network error: transport returned no response\n",
                    got.stderr(),
                    got::toString);
            transport.set(
                    request -> {
                        throw new AssertionError("boom");
                    });
            got = bash.exec("curl -sS https://example.com");
            assertEquals(1, got.exitCode(), got::toString);
            assertEquals("curl: (1) network error: boom\n", got.stderr(), got::toString);
            transport.set(request -> new HttpTransport.Response(70000, List.of(), new byte[0]));
            got = bash.exec("curl -sS https://example.com");
            assertEquals(1, got.exitCode(), got::toString);
            assertTrue(got.stderr().contains("status 70000"), got::toString);
            transport.set(
                    request -> new HttpTransport.Response(200, List.of(), "ok\n".getBytes(UTF_8)));
            expect(bash.exec("curl -sS https://example.com"), 0, "ok\n");
        }
    }

    @Test
    void connectTimeoutsShareClients() throws IOException {
        var transport = new JdkHttpTransport();
        for (int seconds = 1; seconds <= 20; seconds++) {
            var request =
                    new HttpTransport.Request(
                            "GET",
                            url + "/hello",
                            List.of(),
                            null,
                            Duration.ofSeconds(30),
                            Duration.ofSeconds(seconds),
                            1 << 20,
                            true,
                            List.of());
            assertEquals(200, transport.execute(request).status());
        }
        // 1, 2, 5 and 10 seconds
        assertEquals(4, transport.clients.size());
    }

    private static void fails(
            Bash bash,
            AtomicReference<IOException> failure,
            IOException e,
            int exitCode,
            String message) {
        failure.set(e);
        var got = bash.exec("curl -sS https://example.com");
        assertEquals(exitCode, got.exitCode(), got::toString);
        // A refusal and bashkit's own limits carry no number.
        String number = exitCode == 7 || exitCode == 63 ? "" : "(" + exitCode + ") ";
        assertEquals(
                "curl: " + number + "network error: " + message + "\n",
                got.stderr(),
                got::toString);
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
                        .httpTransport(publicly(ECHO_AUTH))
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
                        .httpTransport(publicly(ECHO_AUTH))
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
    void credentialsScopeByUrlAlone() {
        try (var bash =
                Bash.builder()
                        .allow(
                                HttpAccess.readOnly("https://api.example.com/repos/")
                                        .withCredential(Credential.bearer("TOKEN")))
                        .allow(HttpAccess.full("https://api.example.com"))
                        .httpTransport(publicly(ECHO_AUTH))
                        .secrets(Map.of("TOKEN", "s3cret")::get)
                        .build()) {
            expect(
                    bash.exec("curl -s -X DELETE https://api.example.com/repos/x"),
                    0,
                    "Bearer s3cret null\n");
            expect(bash.exec("curl -s -X DELETE https://api.example.com/x"), 0, "null null\n");
        }
    }

    @Test
    void customTransport() {
        var seen = new AtomicReference<HttpTransport.Request>();
        try (var bash =
                Bash.builder()
                        .allow(HttpAccess.full("*"))
                        .httpTransport(
                                publicly(
                                        request -> {
                                            seen.set(request);
                                            return new HttpTransport.Response(
                                                    201,
                                                    List.of(Map.entry("x-mock", "1")),
                                                    "mocked\n".getBytes(UTF_8));
                                        }))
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
