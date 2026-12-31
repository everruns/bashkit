package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;

import java.util.Base64;
import java.util.Collection;
import java.util.List;
import java.util.Map;

/** Encodes a {@link Policy} for {@code bashkit_init}, see {@code policy.rs} of bashkit-wasi. */
final class GuestConfig {

    /** The version of the interface that this package speaks, see the bashkit-wasi README. */
    private static final int INTERFACE_VERSION = 1;

    private GuestConfig() {}

    static byte[] encode(
            Policy policy,
            Map<String, String> secrets,
            List<Hooks.Point> hookPoints,
            Collection<String> hostCommands,
            boolean callerRoot) {
        var w = new Wire.Writer().u8(INTERFACE_VERSION).name(policy.profile());
        w.str(policy.username()).optStr(policy.cwd()).optStr(policy.hostname());
        w.u32(policy.env().size());
        policy.env().forEach((k, v) -> w.str(k).str(v));
        w.u32(policy.commands().size());
        policy.commands().forEach(w::str);
        var limits = policy.limits().values();
        w.u32(limits.size());
        limits.forEach((k, v) -> w.str(k).u64(v));
        w.bool(callerRoot);
        w.u32(policy.http().size());
        for (HttpAccess h : policy.http()) {
            w.str(h.url()).name(h.access()).bool(h.privateIps());
            Credential c = h.credential();
            w.bool(c != null);
            if (c == null) {
                continue;
            }
            String secret = secrets.get(c.secretName());
            switch (c.type()) {
                case BEARER:
                    w.name(Credential.Type.BEARER).str(secret);
                    break;
                case HEADER:
                    w.name(Credential.Type.HEADER).str(c.headerName()).str(secret);
                    break;
                default:
                    String basic = c.user() + ":" + secret;
                    w.name(Credential.Type.HEADER)
                            .str("Authorization")
                            .str(
                                    "Basic "
                                            + Base64.getEncoder()
                                                    .encodeToString(basic.getBytes(UTF_8)));
            }
            w.optStr(c.placeholder());
        }
        w.u32(hookPoints.size());
        hookPoints.forEach(w::name);
        w.u32(hostCommands.size());
        hostCommands.forEach(w::str);
        return w.toByteArray();
    }
}
