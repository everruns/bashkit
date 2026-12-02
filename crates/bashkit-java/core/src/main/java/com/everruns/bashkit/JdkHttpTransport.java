package com.everruns.bashkit;

import com.everruns.bashkit.HttpTransport.Failure;
import com.everruns.bashkit.HttpTransport.Failure.Kind;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InterruptedIOException;
import java.net.Inet6Address;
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

    // java.net.http only has a per-client connect timeout.
    private final Map<Duration, HttpClient> clients = new ConcurrentHashMap<>();

    @Override
    public Response execute(Request request) throws IOException {
        URI uri = URI.create(request.url());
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
                        connectTimeout,
                        t ->
                                HttpClient.newBuilder()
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

    static boolean isPrivate(InetAddress address) {
        if (address.isLoopbackAddress()
                || address.isAnyLocalAddress()
                || address.isLinkLocalAddress()
                || address.isSiteLocalAddress()
                || address.isMulticastAddress()) {
            return true;
        }
        byte[] a = address.getAddress();
        if (address instanceof Inet6Address) {
            return (a[0] & 0xFE) == 0xFC; // unique local fc00::/7
        }
        int first = a[0] & 0xFF;
        int second = a[1] & 0xFF;
        return first == 0
                || first >= 240
                || (first == 100 && (second & 0xC0) == 64) // carrier-grade NAT
                || (first == 192 && second == 0 && (a[2] & 0xFF) == 0)
                || (first == 198 && (second & 0xFE) == 18); // benchmarking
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
