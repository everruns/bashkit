package com.everruns.bashkit;

import java.net.InetAddress;
import java.net.UnknownHostException;
import java.net.http.HttpTimeoutException;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/** Decodes the guest's {@code bashkit_wasi.http} import, see {@code host.rs}. */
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
        int addressCount = in.u32();
        List<InetAddress> addresses = new ArrayList<>(addressCount);
        for (int i = 0; i < addressCount; i++) {
            addresses.add(address(in.bytes()));
        }
        var request =
                new HttpTransport.Request(
                        method,
                        url,
                        headers,
                        body,
                        timeout,
                        connectTimeout == 0 ? null : Duration.ofMillis(connectTimeout),
                        maxResponseBytes,
                        privateIps,
                        addresses);
        if (transport == null) {
            // Fail closed with a stable message even if the guest's own policy check is bypassed.
            return new Wire.Writer()
                    .name(HttpTransport.Failure.Kind.DENIED)
                    .str("network access is not configured")
                    .toByteArray();
        }
        try {
            HttpTransport.Response response = transport.execute(request);
            if (response == null) {
                return failure("transport returned no response");
            }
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
        } catch (VirtualMachineError e) {
            throw e;
        } catch (Throwable e) {
            // THREAT[TM-INT-014]: a broken transport fails only its request.
            return failure(e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage());
        }
    }

    /** Looks up a host name. The guest decides whether its addresses may be used. */
    static byte[] resolve(HttpTransport transport, byte[] data) {
        var in = new Wire.Reader(data);
        String host = in.str();
        if (transport == null) {
            return new Wire.Writer()
                    .name(HttpTransport.Failure.Kind.DENIED)
                    .str("network access is not configured")
                    .toByteArray();
        }
        try {
            List<InetAddress> addresses = transport.resolve(host);
            var out = new Wire.Writer().str("ok").u32(addresses.size());
            for (InetAddress address : addresses) {
                out.bytes(address.getAddress());
            }
            return out.toByteArray();
        } catch (VirtualMachineError e) {
            throw e;
        } catch (UnknownHostException e) {
            return failure("could not resolve host: " + host);
        } catch (HttpTransport.Failure e) {
            return new Wire.Writer().name(e.kind()).str(e.getMessage()).toByteArray();
        } catch (Throwable e) {
            // THREAT[TM-INT-014]: a broken transport fails only its request.
            return failure(e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage());
        }
    }

    private static InetAddress address(byte[] raw) {
        try {
            return InetAddress.getByAddress(raw);
        } catch (UnknownHostException e) {
            throw new IllegalArgumentException(e);
        }
    }

    private static byte[] failure(String message) {
        return new Wire.Writer().str("transport").str(message).toByteArray();
    }
}
