package com.everruns.bashkit;

import java.util.ArrayList;
import java.util.EnumMap;
import java.util.List;
import java.util.Map;
import java.util.function.BiConsumer;
import java.util.function.Consumer;

/** The hooks of one shell, called by the guest's {@code bashkit_java.hook} import. */
final class Hooks {

    private static final System.Logger LOG = System.getLogger(Hooks.class.getName());

    /** The guest's hook points. */
    enum Point {
        BEFORE_EXEC,
        AFTER_EXEC,
        BEFORE_TOOL,
        AFTER_TOOL,
        BEFORE_HTTP,
        AFTER_HTTP,
        ON_ERROR,
        ON_EXIT
    }

    final List<Hook<String>> beforeExec = new ArrayList<>();
    final List<Hook<Hook.ExecOutput>> afterExec = new ArrayList<>();
    final List<Hook<Hook.ToolEvent>> beforeTool = new ArrayList<>();
    final List<Hook<Hook.ToolResult>> afterTool = new ArrayList<>();
    final List<Hook<Hook.HttpRequestEvent>> beforeHttp = new ArrayList<>();
    final List<Consumer<Hook.HttpResponseEvent>> afterHttp = new ArrayList<>();
    final List<Consumer<String>> onError = new ArrayList<>();
    final List<Hook<Integer>> onExit = new ArrayList<>();

    private final Map<Point, List<?>> byPoint =
            new EnumMap<>(
                    Map.<Point, List<?>>of(
                            Point.BEFORE_EXEC, beforeExec,
                            Point.AFTER_EXEC, afterExec,
                            Point.BEFORE_TOOL, beforeTool,
                            Point.AFTER_TOOL, afterTool,
                            Point.BEFORE_HTTP, beforeHttp,
                            Point.AFTER_HTTP, afterHttp,
                            Point.ON_ERROR, onError,
                            Point.ON_EXIT, onExit));

    Hooks copy() {
        var copy = new Hooks();
        copy.beforeExec.addAll(beforeExec);
        copy.afterExec.addAll(afterExec);
        copy.beforeTool.addAll(beforeTool);
        copy.afterTool.addAll(afterTool);
        copy.beforeHttp.addAll(beforeHttp);
        copy.afterHttp.addAll(afterHttp);
        copy.onError.addAll(onError);
        copy.onExit.addAll(onExit);
        return copy;
    }

    /** The points with hooks. */
    List<Point> points() {
        List<Point> points = new ArrayList<>();
        byPoint.forEach(
                (point, hooks) -> {
                    if (!hooks.isEmpty()) {
                        points.add(point);
                    }
                });
        return points;
    }

    /**
     * THREAT[TM-INT-014]: a request this side can't decode, such as an unknown hook point from a
     * newer guest, cancels that one event instead of unwinding through the guest.
     */
    byte[] call(byte[] data) {
        try {
            return dispatch(new Wire.Reader(data));
        } catch (RuntimeException e) {
            return cancel("hook request not understood");
        }
    }

    private byte[] dispatch(Wire.Reader in) {
        Point point = in.name(Point.class);
        switch (point) {
            case BEFORE_EXEC:
                return run(beforeExec, in.str(), Wire.Writer::str);
            case AFTER_EXEC:
                return run(
                        afterExec,
                        new Hook.ExecOutput(in.str(), in.str(), in.str(), in.u32()),
                        (w, e) ->
                                w.str(e.script())
                                        .str(e.stdout())
                                        .str(e.stderr())
                                        .u32(e.exitCode()));
            case BEFORE_TOOL:
                return run(
                        beforeTool,
                        new Hook.ToolEvent(in.str(), strings(in)),
                        (w, e) -> strings(w.str(e.name()), e.args()));
            case AFTER_TOOL:
                return run(
                        afterTool,
                        new Hook.ToolResult(in.str(), in.str(), in.u32()),
                        (w, e) -> w.str(e.name()).str(e.stdout()).u32(e.exitCode()));
            case BEFORE_HTTP:
                return run(
                        beforeHttp,
                        new Hook.HttpRequestEvent(in.str(), in.str(), headers(in)),
                        (w, e) -> headers(w.str(e.method()).str(e.url()), e.headers()));
            case AFTER_HTTP:
                return observe(
                        afterHttp,
                        new Hook.HttpResponseEvent(in.str(), in.u32(), headers(in)),
                        (w, e) -> headers(w.str(e.url()).u32(e.status()), e.headers()));
            case ON_ERROR:
                return observe(onError, in.str(), Wire.Writer::str);
            case ON_EXIT:
                return run(onExit, in.u32(), Wire.Writer::u32);
            default:
                return cancel("unknown hook point");
        }
    }

    private static <E> byte[] run(List<Hook<E>> hooks, E event, BiConsumer<Wire.Writer, E> write) {
        try {
            for (Hook<E> hook : hooks) {
                Hook.Action<E> action = hook.apply(event);
                if (action == null) {
                    return cancel("hook returned null");
                }
                if (action.reason() != null) {
                    return cancel(action.reason());
                }
                if (action.event() == null) {
                    return cancel("hook returned no event");
                }
                event = action.event();
            }
            return proceed(event, write);
        } catch (Throwable e) {
            return failed(e);
        }
    }

    /** Answers with the event unchanged. */
    private static <E> byte[] observe(
            List<Consumer<E>> hooks, E event, BiConsumer<Wire.Writer, E> write) {
        try {
            for (Consumer<E> hook : hooks) {
                hook.accept(event);
            }
            return proceed(event, write);
        } catch (Throwable e) {
            return failed(e);
        }
    }

    /** THREAT[TM-INT-014]: cancels on any failure but the JVM's own, which aborts the shell. */
    private static byte[] failed(Throwable e) {
        if (e instanceof VirtualMachineError) {
            throw (VirtualMachineError) e;
        }
        // The exception can carry host details (paths, URLs, credentials), so the script sees only
        // a fixed reason and the embedder's log gets the rest.
        LOG.log(System.Logger.Level.WARNING, "Bashkit hook failed, event cancelled", e);
        return cancel("hook failed");
    }

    private static <E> byte[] proceed(E event, BiConsumer<Wire.Writer, E> write) {
        var out = new Wire.Writer().bool(false);
        write.accept(out, event);
        return out.toByteArray();
    }

    private static byte[] cancel(String reason) {
        return new Wire.Writer().bool(true).str(reason).toByteArray();
    }

    private static List<String> strings(Wire.Reader in) {
        int n = in.u32();
        List<String> values = new ArrayList<>(n);
        for (int i = 0; i < n; i++) {
            values.add(in.str());
        }
        return values;
    }

    private static void strings(Wire.Writer out, List<String> values) {
        out.u32(values.size());
        values.forEach(out::str);
    }

    private static List<Map.Entry<String, String>> headers(Wire.Reader in) {
        int n = in.u32();
        List<Map.Entry<String, String>> headers = new ArrayList<>(n);
        for (int i = 0; i < n; i++) {
            headers.add(Map.entry(in.str(), in.str()));
        }
        return headers;
    }

    private static void headers(Wire.Writer out, List<Map.Entry<String, String>> headers) {
        out.u32(headers.size());
        headers.forEach(h -> out.str(h.getKey()).str(h.getValue()));
    }
}
