package com.everruns.bashkit;

import java.io.IOException;
import java.net.http.HttpTimeoutException;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/** Decodes the guest's {@code bashkit_java.http} import, see {@code host.rs}. */
final class HostCalls {

    private HostCalls() {}

    static byte[] http(HttpTransport transport, byte[] data) {
        var in = new Wire.Reader(data);
        String method = in.str();
        String url = in.str();
        int count = in.u32();
        List<Map.Entry<String, String>> headers = new ArrayList<>(count);
        for (int i = 0; i < count; i++) {
            headers.add(Map.entry(in.str(), in.str()));
        }
        byte[] body = in.bool() ? in.bytes() : null;
        Duration timeout = Duration.ofMillis(in.u64());
        long connectTimeout = in.u64();
        long maxResponseBytes = in.u64();
        boolean privateIps = in.bool();
        var request =
                new HttpTransport.Request(
                        method,
                        url,
                        headers,
                        body,
                        timeout,
                        connectTimeout == 0 ? null : Duration.ofMillis(connectTimeout),
                        maxResponseBytes,
                        privateIps);
        try {
            HttpTransport.Response response = transport.execute(request);
            var out = new Wire.Writer().str("ok").u32(response.status());
            out.u32(response.headers().size());
            for (var header : response.headers()) {
                out.str(header.getKey()).str(header.getValue());
            }
            return out.bytes(response.body()).toByteArray();
        } catch (HttpTransport.Failure e) {
            return new Wire.Writer().name(e.kind()).str(e.getMessage()).toByteArray();
        } catch (HttpTimeoutException e) {
            return new Wire.Writer()
                    .name(HttpTransport.Failure.Kind.TIMEOUT)
                    .str("operation timed out")
                    .toByteArray();
        } catch (IOException | RuntimeException e) {
            return new Wire.Writer().str("transport").str(describe(e)).toByteArray();
        }
    }

    private static String describe(Exception e) {
        return e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
    }
}
