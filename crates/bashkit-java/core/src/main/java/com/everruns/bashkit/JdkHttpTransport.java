package com.everruns.bashkit;

import com.everruns.bashkit.HttpTransport.Failure;
import com.everruns.bashkit.HttpTransport.Failure.Kind;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InterruptedIOException;
import java.net.InetAddress;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpRequest.BodyPublishers;
import java.net.http.HttpResponse;
import java.net.http.HttpResponse.BodySubscriber;
import java.net.http.HttpTimeoutException;
import java.nio.ByteBuffer;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionStage;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Flow;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

final class JdkHttpTransport implements HttpTransport {

    // THREAT[TM-DOS-161]: a connect timeout is per client, so buckets cap the clients.
    private static final long[] BUCKETS = {1, 2, 5, 10, 30, 60, 120, 300, 600};

    final Map<Duration, HttpClient> clients = new ConcurrentHashMap<>();

    @Override
    public Response execute(Request request) throws IOException {
        URI uri = URI.create(request.url());
        // THREAT[TM-NET-036]: the JDK resolves the host again to connect.
        if (!request.privateIpsAllowed()) {
            for (InetAddress address : InetAddress.getAllByName(uri.getHost())) {
                if (isPrivate(address)) {
                    throw new Failure(
                            Kind.DENIED,
                            uri.getHost() + " resolves to private IP " + address.getHostAddress());
                }
            }
        }
        var builder =
                HttpRequest.newBuilder(uri)
                        .timeout(request.timeout())
                        .method(
                                request.method(),
                                request.body() == null
                                        ? BodyPublishers.noBody()
                                        : BodyPublishers.ofByteArray(request.body()));
        for (var header : request.headers()) {
            try {
                builder.header(header.getKey(), header.getValue());
            } catch (IllegalArgumentException restricted) {
                // e.g. Expect, or Referer on Java 11: the JDK refuses to send them.
            }
        }
        Duration connectTimeout =
                request.connectTimeout() != null
                        ? request.connectTimeout()
                        : min(request.timeout(), Duration.ofSeconds(10));
        HttpClient client =
                clients.computeIfAbsent(
                        bucket(connectTimeout),
                        t ->
                                HttpClient.newBuilder()
                                        // THREAT[TM-NET-033]: no host proxy.
                                        .proxy(HttpClient.Builder.NO_PROXY)
                                        .version(HttpClient.Version.HTTP_1_1)
                                        .followRedirects(HttpClient.Redirect.NEVER)
                                        .connectTimeout(t)
                                        .build());
        var future =
                client.sendAsync(builder.build(), info -> new Capped(request.maxResponseBytes()));
        HttpResponse<byte[]> response;
        try {
            response = future.get(request.timeout().toMillis(), TimeUnit.MILLISECONDS);
        } catch (TimeoutException e) {
            future.cancel(true);
            throw new Failure(Kind.TIMEOUT, "operation timed out");
        } catch (InterruptedException e) {
            future.cancel(true);
            Thread.currentThread().interrupt();
            throw new InterruptedIOException();
        } catch (ExecutionException e) {
            Throwable cause = e.getCause();
            if (cause instanceof HttpTimeoutException) {
                throw new Failure(Kind.TIMEOUT, "operation timed out");
            }
            if (cause instanceof IOException) {
                throw (IOException) cause;
            }
            throw new IOException(cause);
        }
        List<Map.Entry<String, String>> headers = new ArrayList<>();
        response.headers()
                .map()
                .forEach(
                        (name, values) -> {
                            for (String value : values) {
                                headers.add(Map.entry(name.toLowerCase(Locale.ROOT), value));
                            }
                        });
        return new Response(response.statusCode(), headers, response.body());
    }

    private static Duration min(Duration a, Duration b) {
        return a.compareTo(b) < 0 ? a : b;
    }

    /** The largest bucket not above {@code timeout}, or the smallest one. */
    private static Duration bucket(Duration timeout) {
        long seconds = BUCKETS[0];
        for (long bucket : BUCKETS) {
            if (bucket <= timeout.getSeconds()) {
                seconds = bucket;
            }
        }
        return Duration.ofSeconds(seconds);
    }

    /** Bashkit's {@code is_private_ip}, range for range. */
    static boolean isPrivate(InetAddress address) {
        byte[] a = address.getAddress();
        return a.length == 4 ? isPrivateV4(a, 0) : isPrivateV6(a);
    }

    private static boolean isPrivateV4(byte[] a, int at) {
        int o0 = a[at] & 0xFF;
        int o1 = a[at + 1] & 0xFF;
        int o2 = a[at + 2] & 0xFF;
        return o0 == 0
                || o0 == 10
                || o0 == 127
                || (o0 == 100 && (o1 & 0xC0) == 64)
                || (o0 == 169 && o1 == 254)
                || (o0 == 172 && (o1 & 0xF0) == 16)
                || (o0 == 192 && o1 == 0 && (o2 == 0 || o2 == 2))
                || (o0 == 192 && o1 == 168)
                || (o0 == 198 && (o1 & 0xFE) == 18)
                || (o0 == 198 && o1 == 51 && o2 == 100)
                || (o0 == 203 && o1 == 0 && o2 == 113)
                || o0 >= 224;
    }

    private static boolean isPrivateV6(byte[] a) {
        int[] s = new int[8];
        for (int i = 0; i < 8; i++) {
            s[i] = (a[2 * i] & 0xFF) << 8 | (a[2 * i + 1] & 0xFF);
        }
        boolean zero5 = s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0;
        if (zero5 && s[5] == 0xFFFF) {
            return isPrivateV4(a, 12); // IPv4-mapped
        }
        if (zero5 && s[5] == 0 && s[6] != 0) {
            return isPrivateV4(a, 12); // IPv4-compatible
        }
        if (s[0] == 0x64 && s[1] == 0xFF9B && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0) {
            return isPrivateV4(a, 12); // NAT64
        }
        if (s[0] == 0x2002) {
            return isPrivateV4(a, 2); // 6to4
        }
        return (zero5 && s[5] == 0 && s[6] == 0)
                || (s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0xFFFF && s[5] == 0)
                || (s[0] == 0x100 && s[1] == 0 && s[2] == 0 && s[3] == 0)
                || (s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xDB8))
                || (s[0] == 0x2001 && s[1] == 2 && s[2] == 0)
                || (s[0] == 0x2001 && ((s[1] & 0xFFF0) == 0x10 || (s[1] & 0xFFF0) == 0x20))
                || (s[0] == 0x3FFF && (s[1] & 0xF000) == 0)
                || s[0] == 0x5F00
                || (s[0] == 0x64 && s[1] == 0xFF9B && s[2] == 1)
                || (s[0] & 0xFE00) == 0xFC00
                || (s[0] & 0xFFC0) == 0xFE80
                || (s[0] & 0xFFC0) == 0xFEC0
                || (s[0] & 0xFF00) == 0xFF00;
    }

    /** Collects the body, failing as soon as it exceeds the limit. */
    private static final class Capped implements BodySubscriber<byte[]> {
        private final long max;
        private final ByteArrayOutputStream out = new ByteArrayOutputStream();
        private final CompletableFuture<byte[]> result = new CompletableFuture<>();
        private Flow.Subscription subscription;

        Capped(long max) {
            this.max = max;
        }

        @Override
        public CompletionStage<byte[]> getBody() {
            return result;
        }

        @Override
        public void onSubscribe(Flow.Subscription subscription) {
            this.subscription = subscription;
            subscription.request(Long.MAX_VALUE);
        }

        @Override
        public void onNext(List<ByteBuffer> buffers) {
            if (result.isDone()) {
                return;
            }
            for (ByteBuffer buffer : buffers) {
                if (out.size() + buffer.remaining() > max) {
                    subscription.cancel();
                    result.completeExceptionally(
                            new Failure(Kind.TOO_LARGE, "exceeded " + max + " bytes limit"));
                    return;
                }
                byte[] chunk = new byte[buffer.remaining()];
                buffer.get(chunk);
                out.write(chunk, 0, chunk.length);
            }
        }

        @Override
        public void onError(Throwable throwable) {
            result.completeExceptionally(throwable);
        }

        @Override
        public void onComplete() {
            result.complete(out.toByteArray());
        }
    }
}
