package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;

import io.roastedroot.zerofs.Configuration;
import io.roastedroot.zerofs.ZeroFs;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.FileSystem;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.Arrays;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.function.LongSupplier;
import java.util.function.Supplier;
import java.util.function.UnaryOperator;
import run.endive.runtime.HostFunction;
import run.endive.runtime.ImportValues;
import run.endive.runtime.Instance;
import run.endive.runtime.Memory;
import run.endive.wasi.WasiOptions;
import run.endive.wasi.WasiPreview1;
import run.endive.wasm.WasmModule;
import run.endive.wasm.types.FunctionType;
import run.endive.wasm.types.ValType;

/**
 * A <a href="https://github.com/everruns/bashkit">Bashkit</a> shell running in its own Wasm
 * instance. Shell state (variables, functions, cwd) persists across {@link #exec(String)} calls,
 * and the shell's filesystem is {@link #root()}, an in-memory ZeroFs unless another one is given.
 *
 * <p>Not thread-safe.
 */
public final class Bash implements AutoCloseable {

    private static final WasmModule MODULE = BashkitModule.load();
    private static final String ABORTED = "Bashkit aborted, this Bash can't be used anymore";

    private final Policy policy;
    private final FileSystem ownedFs;
    private final Path root;
    private final ByteArrayOutputStream wasiStderr = new ByteArrayOutputStream();
    private final WasiPreview1 wasi;
    private final HttpTransport httpTransport;
    private final Hooks hooks;
    private final Commands commands;
    private final Bashkit_ModuleExports exports;
    private final Memory memory;

    /** Volatile: a {@link Command} may call back from its own thread. */
    private volatile boolean busy;

    private String aborted;

    private Bash(Builder builder) {
        policy = builder.policy.build();
        hooks = builder.hooks.copy();
        commands = new Commands(builder.commands);
        byte[] config =
                GuestConfig.encode(
                        policy,
                        resolve(policy, builder.secrets),
                        hooks.points(),
                        commands.names(),
                        builder.root != null);
        if (builder.root == null) {
            ownedFs =
                    ZeroFs.newFileSystem(
                            Configuration.unix().toBuilder().setAttributeViews("unix").build());
            root = ownedFs.getPath("/");
        } else {
            ownedFs = null;
            root = builder.root;
        }
        try {
            Files.createDirectories(root.resolve("tmp"));
            Files.createDirectories(root.resolve("home").resolve(policy.username()));
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        wasi =
                WasiPreview1.builder()
                        .withOptions(
                                WasiOptions.builder()
                                        .withDirectory("/", root)
                                        .withStderr(wasiStderr)
                                        .build())
                        .build();
        httpTransport =
                builder.httpTransport != null
                        ? builder.httpTransport
                        : policy.http().isEmpty() ? null : HttpTransport.jdk();
        var instance =
                Instance.builder(MODULE)
                        .withMachineFactory(BashkitModule::create)
                        .withImportValues(
                                ImportValues.builder()
                                        .addFunction(wasi.toHostFunctions())
                                        .addFunction(
                                                hostFunction(
                                                        "http",
                                                        r -> HostCalls.http(httpTransport, r)),
                                                hostFunction(
                                                        "resolve",
                                                        r -> HostCalls.resolve(httpTransport, r)),
                                                hostFunction("hook", hooks::call),
                                                hostFunction("command", commands::call))
                                        .build())
                        .build();
        exports = new Bashkit_ModuleExports(instance);
        memory = exports.memory();
        if (withInput(config, exports::bashkitInit) != 0) {
            throw new IllegalArgumentException(lastError());
        }
    }

    /** A shell with the default {@link Policy}: every built-in command, nothing outside. */
    public static Builder builder() {
        return new Builder(Policy.builder());
    }

    public static Builder builder(Policy policy) {
        return new Builder(policy.toBuilder());
    }

    private static Map<String, String> resolve(Policy policy, Function<String, String> resolver) {
        Map<String, String> values = new HashMap<>();
        for (String name : policy.secretNames()) {
            String value = resolver == null ? null : resolver.apply(name);
            if (value == null) {
                throw new IllegalArgumentException("secret " + name + " is not set");
            }
            values.put(name, value);
        }
        return values;
    }

    /** Runs a script; a non-zero exit code is a result, not an exception. */
    public ExecResult exec(String script) {
        long packed =
                guarded(
                        () -> {
                            try {
                                return withInput(script.getBytes(UTF_8), exports::bashkitExec);
                            } finally {
                                // The guest closes its commands, but not after a trap.
                                commands.closeAll();
                            }
                        });
        if (packed == 0) {
            throw new IllegalStateException(lastError());
        }
        byte[] buf = take(packed);
        int exitCode = readInt(buf, 0);
        int outLen = readInt(buf, 4);
        int errLen = readInt(buf, 8);
        return new ExecResult(
                exitCode,
                new String(buf, 12, outLen, UTF_8),
                new String(buf, 12 + outLen, errLen, UTF_8));
    }

    /** The commands this shell provides. */
    public List<String> builtinNames() {
        String names = new String(take(guarded(() -> call(exports::bashkitBuiltins))), UTF_8);
        return names.isEmpty() ? List.of() : Arrays.asList(names.split("\0"));
    }

    /** Bashkit snapshot of the shell state and of every file under {@link #root()}. */
    public byte[] snapshot() {
        long packed = guarded(() -> call(exports::bashkitSnapshot));
        if (packed == 0) {
            throw new IllegalStateException(lastError());
        }
        return take(packed);
    }

    /** Replaces the shell state and the files under {@link #root()} with a {@link #snapshot()}. */
    public void restoreSnapshot(byte[] snapshot) {
        if (guarded(() -> withInput(snapshot, exports::bashkitRestore)) != 0) {
            throw new IllegalArgumentException(lastError());
        }
    }

    /** The effective policy. */
    public Policy policy() {
        return policy;
    }

    /** The shell's {@code /}, readable and writable with {@link java.nio.file.Files}. */
    public Path root() {
        return root;
    }

    @Override
    public void close() {
        wasi.close();
        if (ownedFs != null) {
            try {
                ownedFs.close();
            } catch (IOException e) {
                throw new UncheckedIOException(e);
            }
        }
    }

    /** Rejects calls from inside a callback, a {@link Hook} or {@link Command}, into the same shell. */
    private long guarded(LongSupplier call) {
        if (busy) {
            throw new IllegalStateException("this Bash is running and can't be called back");
        }
        busy = true;
        try {
            return call.getAsLong();
        } finally {
            busy = false;
        }
    }

    private HostFunction hostFunction(String name, UnaryOperator<byte[]> handler) {
        return new HostFunction(
                "bashkit_java",
                name,
                FunctionType.of(List.of(ValType.I32, ValType.I32), List.of(ValType.I64)),
                (instance, args) -> {
                    byte[] reply = handler.apply(memory.readBytes((int) args[0], (int) args[1]));
                    int ptr = (int) exports.bashkitAlloc(reply.length);
                    memory.write(ptr, reply);
                    return new long[] {((long) ptr << 32) | reply.length};
                });
    }

    private interface WasmCall {
        long apply(int ptr, int len);
    }

    private long withInput(byte[] bytes, WasmCall fn) {
        int ptr = (int) call(() -> exports.bashkitAlloc(bytes.length));
        write(ptr, bytes);
        long result = call(() -> fn.apply(ptr, bytes.length));
        free(ptr, bytes.length);
        return result;
    }

    /** Calls the guest; a trap or error unwinding through it makes the instance unusable. */
    private long call(LongSupplier fn) {
        return guest(fn::getAsLong);
    }

    /**
     * Runs {@code fn} against the guest: a call, or a read or write of its memory at a pointer it
     * returned. THREAT[TM-INT-014]: any failure, including a corrupt guest pointer, aborts.
     */
    private <T> T guest(Supplier<T> fn) {
        if (aborted != null) {
            throw new IllegalStateException(aborted);
        }
        try {
            return fn.get();
        } catch (RuntimeException e) {
            // THREAT[TM-INT-014]: the guest stopped mid-call.
            throw new IllegalStateException(abort(), e);
        } catch (Error e) {
            abort();
            throw e;
        }
    }

    /**
     * Marks the shell aborted before anything that can fail, so an error while reading the panic
     * (such as running out of memory) still leaves the instance unusable.
     */
    private String abort() {
        aborted = ABORTED;
        try {
            String panic = wasiStderr.toString(UTF_8).trim();
            if (!panic.isEmpty()) {
                aborted = ABORTED + ": " + panic;
            }
        } catch (Throwable ignored) {
            // Keep the generic message; the shell is already marked.
        }
        return aborted;
    }

    private byte[] read(int ptr, int len) {
        return guest(() -> memory.readBytes(ptr, len));
    }

    private void write(int ptr, byte[] bytes) {
        guest(
                () -> {
                    memory.write(ptr, bytes);
                    return null;
                });
    }

    private void free(int ptr, int len) {
        call(
                () -> {
                    exports.bashkitFree(ptr, len);
                    return 0;
                });
    }

    private byte[] take(long packed) {
        int ptr = (int) (packed >>> 32);
        int len = (int) packed;
        byte[] bytes = read(ptr, len);
        free(ptr, len);
        return bytes;
    }

    private String lastError() {
        long packed = call(exports::bashkitLastError);
        return new String(read((int) (packed >>> 32), (int) packed), UTF_8);
    }

    private static int readInt(byte[] buf, int offset) {
        return (buf[offset] & 0xFF)
                | (buf[offset + 1] & 0xFF) << 8
                | (buf[offset + 2] & 0xFF) << 16
                | (buf[offset + 3] & 0xFF) << 24;
    }

    /** Configuration for a new {@link Bash}: a {@link Policy} plus the Java side of its I/O. */
    public static final class Builder {
        private final Policy.Builder policy;
        private Function<String, String> secrets;
        private Path root;
        private HttpTransport httpTransport;
        private final Hooks hooks = new Hooks();
        private final Map<String, Command> commands = new LinkedHashMap<>();

        private Builder(Policy.Builder policy) {
            this.policy = policy;
        }

        /** See {@link Policy.Builder#allow(HttpAccess)}. */
        public Builder allow(HttpAccess access) {
            policy.allow(access);
            return this;
        }

        /** See {@link Policy.Builder#commands(String...)}. */
        public Builder commands(String... names) {
            policy.commands(names);
            return this;
        }

        public Builder profile(ExecutionProfile profile) {
            policy.profile(profile);
            return this;
        }

        /** See {@link Policy.Builder#limits(Limits)}. */
        public Builder limits(Limits limits) {
            policy.limits(limits);
            return this;
        }

        /** See {@link Policy.Builder#timeout(Duration)}. */
        public Builder timeout(Duration timeout) {
            policy.timeout(timeout);
            return this;
        }

        public Builder env(String name, String value) {
            policy.env(name, value);
            return this;
        }

        public Builder cwd(String cwd) {
            policy.cwd(cwd);
            return this;
        }

        /** See {@link Policy.Builder#username(String)}. */
        public Builder username(String username) {
            policy.username(username);
            return this;
        }

        public Builder hostname(String hostname) {
            policy.hostname(hostname);
            return this;
        }

        /** Resolves the secret names in credentials, e.g. {@code System::getenv}. */
        public Builder secrets(Function<String, String> secrets) {
            this.secrets = secrets;
            return this;
        }

        /**
         * Uses {@code root} as the shell's {@code /}; the caller keeps ownership. The file system
         * must support the {@code unix} attribute view, e.g. ZeroFs configured with {@code
         * setAttributeViews("unix")}.
         */
        public Builder fileSystem(Path root) {
            this.root = root;
            return this;
        }

        /** Replaces the {@link HttpTransport#jdk() default transport}. */
        public Builder httpTransport(HttpTransport transport) {
            this.httpTransport = transport;
            return this;
        }

        /**
         * Adds a command that Java implements, see {@link Command}. It replaces a built-in one of
         * that name, and {@link #commands(String...)} doesn't affect it.
         */
        public Builder command(String name, Command command) {
            if (name.isEmpty() || !name.chars().allMatch(c -> c > ' ' && c != '/' && c != 0x7f)) {
                throw new IllegalArgumentException("not a command name: '" + name + "'");
            }
            commands.put(name, Objects.requireNonNull(command));
            return this;
        }

        /** Gets each script before it runs; cancelling makes the exec exit 1. */
        public Builder beforeExec(Hook<String> hook) {
            hooks.beforeExec.add(Objects.requireNonNull(hook));
            return this;
        }

        /** Gets each exec's output, which it may change; cancelling makes the exec exit 1. */
        public Builder afterExec(Hook<Hook.ExecOutput> hook) {
            hooks.afterExec.add(Objects.requireNonNull(hook));
            return this;
        }

        /** Gets each command and its arguments; cancelling makes the command exit 1. */
        public Builder beforeTool(Hook<Hook.ToolEvent> hook) {
            hooks.beforeTool.add(Objects.requireNonNull(hook));
            return this;
        }

        /** Gets each command's output, which it may change; cancelling makes it exit 1. */
        public Builder afterTool(Hook<Hook.ToolResult> hook) {
            hooks.afterTool.add(Objects.requireNonNull(hook));
            return this;
        }

        /**
         * Gets each HTTP request, credentials included, before the {@link Policy} checks it;
         * cancelling fails the request.
         */
        public Builder beforeHttp(Hook<Hook.HttpRequestEvent> hook) {
            hooks.beforeHttp.add(Objects.requireNonNull(hook));
            return this;
        }

        public Builder afterHttp(Consumer<Hook.HttpResponseEvent> hook) {
            hooks.afterHttp.add(Objects.requireNonNull(hook));
            return this;
        }

        /** Gets each error message an exec reports. */
        public Builder onError(Consumer<String> hook) {
            hooks.onError.add(Objects.requireNonNull(hook));
            return this;
        }

        /** Gets the code passed to {@code exit}; cancelling makes the script carry on. */
        public Builder onExit(Hook<Integer> hook) {
            hooks.onExit.add(Objects.requireNonNull(hook));
            return this;
        }

        public Bash build() {
            return new Bash(this);
        }
    }
}
