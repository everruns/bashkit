package com.everruns.bashkit;

import java.io.IOException;
import java.time.Duration;
import java.util.List;
import java.util.Map;
import java.util.Objects;

/**
 * Performs the HTTP requests of {@code curl}, {@code wget} and {@code http} after the {@link
 * Policy} and Bashkit's checks have run. Implementations must
 * not follow redirects or decompress bodies; Bashkit does both.
 */
@FunctionalInterface
public interface HttpTransport {

    /**
     * Throws {@link Failure} for policy denials, timeouts and oversized bodies, any other {@link
     * IOException} becomes a network error ({@code curl} exit 1).
     */
    Response execute(Request request) throws IOException;

    /**
     * The default transport over {@link java.net.http.HttpClient}, without JVM proxies; it rejects
     * hosts resolving to private IPs unless {@link Request#privateIpsAllowed()}.
     */
    static HttpTransport jdk() {
        return new JdkHttpTransport();
    }

    final class Request {
        private final String method;
        private final String url;
        private final List<Map.Entry<String, String>> headers;
        private final byte[] body;
        private final Duration timeout;
        private final Duration connectTimeout;
        private final long maxResponseBytes;
        private final boolean privateIpsAllowed;

        Request(
                String method,
                String url,
                List<Map.Entry<String, String>> headers,
                byte[] body,
                Duration timeout,
                Duration connectTimeout,
                long maxResponseBytes,
                boolean privateIpsAllowed) {
            this.method = method;
            this.url = url;
            this.headers = headers;
            this.body = body;
            this.timeout = timeout;
            this.connectTimeout = connectTimeout;
            this.maxResponseBytes = maxResponseBytes;
            this.privateIpsAllowed = privateIpsAllowed;
        }

        public String method() {
            return method;
        }

        public String url() {
            return url;
        }

        public List<Map.Entry<String, String>> headers() {
            return headers;
        }

        /** The request body, or {@code null}. */
        public byte[] body() {
            return body;
        }

        public Duration timeout() {
            return timeout;
        }

        /** The connect timeout, or {@code null} when unset. */
        public Duration connectTimeout() {
            return connectTimeout;
        }

        public long maxResponseBytes() {
            return maxResponseBytes;
        }

        /** Whether the grant that allowed this request covers private IPs. */
        public boolean privateIpsAllowed() {
            return privateIpsAllowed;
        }
    }

    final class Response {
        private final int status;
        private final List<Map.Entry<String, String>> headers;
        private final byte[] body;

        /** Header names should be lowercase. */
        public Response(int status, List<Map.Entry<String, String>> headers, byte[] body) {
            if (status < 100 || status > 999) {
                throw new IllegalArgumentException("status " + status + " is not 100-999");
            }
            this.status = status;
            this.headers = Objects.requireNonNull(headers, "headers");
            this.body = Objects.requireNonNull(body, "body");
        }

        public int status() {
            return status;
        }

        public List<Map.Entry<String, String>> headers() {
            return headers;
        }

        public byte[] body() {
            return body;
        }
    }

    /** A failure Bashkit reports with a specific exit code. */
    final class Failure extends IOException {
        private static final long serialVersionUID = 1L;

        public enum Kind {
            DENIED,
            TIMEOUT,
            TOO_LARGE
        }

        private final Kind kind;

        public Failure(Kind kind, String message) {
            super(message);
            this.kind = kind;
        }

        public Kind kind() {
            return kind;
        }
    }
}
