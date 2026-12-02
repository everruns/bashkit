package com.everruns.bashkit;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * A callback that gets an event and returns it, possibly changed, or cancels; see {@link
 * Bash.Builder#beforeExec} and the other hook methods. It runs on the thread calling {@link
 * Bash#exec} and must not call back into the same {@link Bash}.
 */
@FunctionalInterface
public interface Hook<E> {

    Action<E> apply(E event);

    static <E> Action<E> proceed(E event) {
        return new Action<>(event, null);
    }

    static <E> Action<E> cancel(String reason) {
        return new Action<>(null, Policy.requireNonEmpty(reason, "reason"));
    }

    final class Action<E> {
        private final E event;
        private final String reason;

        private Action(E event, String reason) {
            this.event = event;
            this.reason = reason;
        }

        /** The event to continue with, or {@code null} when cancelled. */
        public E event() {
            return event;
        }

        /** Why it was cancelled, or {@code null}. */
        public String reason() {
            return reason;
        }
    }

    final class ExecOutput {
        private final String script;
        private final String stdout;
        private final String stderr;
        private final int exitCode;

        ExecOutput(String script, String stdout, String stderr, int exitCode) {
            this.script = script;
            this.stdout = stdout;
            this.stderr = stderr;
            this.exitCode = exitCode;
        }

        public String script() {
            return script;
        }

        public String stdout() {
            return stdout;
        }

        public String stderr() {
            return stderr;
        }

        public int exitCode() {
            return exitCode;
        }

        public ExecOutput withStdout(String stdout) {
            return new ExecOutput(script, stdout, stderr, exitCode);
        }

        public ExecOutput withStderr(String stderr) {
            return new ExecOutput(script, stdout, stderr, exitCode);
        }

        public ExecOutput withExitCode(int exitCode) {
            return new ExecOutput(script, stdout, stderr, exitCode);
        }
    }

    /** A command and its arguments. */
    final class ToolEvent {
        private final String name;
        private final List<String> args;

        ToolEvent(String name, List<String> args) {
            this.name = name;
            this.args = List.copyOf(args);
        }

        public String name() {
            return name;
        }

        public List<String> args() {
            return args;
        }

        public ToolEvent withArgs(List<String> args) {
            return new ToolEvent(name, args);
        }
    }

    final class ToolResult {
        private final String name;
        private final String stdout;
        private final int exitCode;

        ToolResult(String name, String stdout, int exitCode) {
            this.name = name;
            this.stdout = stdout;
            this.exitCode = exitCode;
        }

        public String name() {
            return name;
        }

        public String stdout() {
            return stdout;
        }

        public int exitCode() {
            return exitCode;
        }

        public ToolResult withStdout(String stdout) {
            return new ToolResult(name, stdout, exitCode);
        }

        public ToolResult withExitCode(int exitCode) {
            return new ToolResult(name, stdout, exitCode);
        }
    }

    final class HttpRequestEvent {
        private final String method;
        private final String url;
        private final List<Map.Entry<String, String>> headers;

        HttpRequestEvent(String method, String url, List<Map.Entry<String, String>> headers) {
            this.method = method;
            this.url = url;
            this.headers = List.copyOf(headers);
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

        public HttpRequestEvent withUrl(String url) {
            return new HttpRequestEvent(method, url, headers);
        }

        public HttpRequestEvent withHeaders(List<Map.Entry<String, String>> headers) {
            return new HttpRequestEvent(method, url, headers);
        }

        /** Replaces any header with this name. */
        public HttpRequestEvent withHeader(String name, String value) {
            List<Map.Entry<String, String>> copy = new ArrayList<>();
            for (var header : headers) {
                if (!header.getKey().equalsIgnoreCase(name)) {
                    copy.add(header);
                }
            }
            copy.add(Map.entry(name, value));
            return new HttpRequestEvent(method, url, copy);
        }

        @Override
        public String toString() {
            return method.toUpperCase(Locale.ROOT) + " " + url;
        }
    }

    final class HttpResponseEvent {
        private final String url;
        private final int status;
        private final List<Map.Entry<String, String>> headers;

        HttpResponseEvent(String url, int status, List<Map.Entry<String, String>> headers) {
            this.url = url;
            this.status = status;
            this.headers = List.copyOf(headers);
        }

        public String url() {
            return url;
        }

        public int status() {
            return status;
        }

        public List<Map.Entry<String, String>> headers() {
            return headers;
        }
    }
}
