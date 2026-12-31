package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;

import java.io.IOException;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.Collections;
import java.util.Deque;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;

/**
 * The {@link Command}s of one shell, driven by the guest's {@code bashkit_wasi.command} import,
 * see {@code commands.rs}. Only the thread calling {@code exec} uses this class; a {@link Run} is
 * shared with the thread of its command.
 */
final class Commands {

    private static final System.Logger LOG = System.getLogger(Commands.class.getName());

    /** Output a command can be ahead of the guest, as much as a pipe of the shell holds. */
    private static final int CAPACITY = 4096;

    private final Map<String, Command> commands;
    private final Map<Integer, Run> runs = new HashMap<>();
    private int lastId;

    Commands(Map<String, Command> commands) {
        this.commands = new LinkedHashMap<>(commands);
    }

    Collection<String> names() {
        return commands.keySet();
    }

    /** THREAT[TM-INT-014]: a failure answers the guest, it never unwinds through it. */
    byte[] call(byte[] data) {
        try {
            return dispatch(new Wire.Reader(data));
        } catch (RuntimeException e) {
            return new byte[0];
        }
    }

    private byte[] dispatch(Wire.Reader in) {
        String op = in.str();
        if (op.equals("start")) {
            return start(in);
        }
        int id = in.u32();
        Run run = runs.get(id);
        switch (op) {
            case "next":
                Wire.Writer event = run.next(in.u32());
                if (run.exited) {
                    runs.remove(id);
                }
                return event.toByteArray();
            case "input":
                run.input(in.bytes());
                return new byte[0];
            case "close":
                runs.remove(id).close();
                return new byte[0];
            default:
                throw new IllegalArgumentException(op);
        }
    }

    private byte[] start(Wire.Reader in) {
        String name = in.str();
        int count = in.u32();
        List<String> args = new ArrayList<>(count);
        for (int i = 0; i < count; i++) {
            args.add(in.str());
        }
        count = in.u32();
        Map<String, String> env = new HashMap<>();
        for (int i = 0; i < count; i++) {
            env.put(in.str(), in.str());
        }
        var run = new Run(commands.get(name), name, args, env, in.str());
        try {
            run.thread.start();
        } catch (OutOfMemoryError e) {
            // No thread left. It fails this command, not the shell.
            LOG.log(System.Logger.Level.WARNING, "No thread for a Bashkit command", e);
            return new Wire.Writer().bool(false).str("cannot start").toByteArray();
        }
        runs.put(++lastId, run);
        return new Wire.Writer().bool(true).u32(lastId).toByteArray();
    }

    void closeAll() {
        runs.values().forEach(Run::close);
        runs.clear();
    }

    /** One run. Its monitor guards the state that both threads use. */
    private static final class Run implements Runnable, Command.Context {

        private final Command command;
        private final String name;
        private final List<String> args;
        private final Map<String, String> env;
        private final String cwd;
        private final Thread thread;
        private final OutputStream stdout = new Output("stdout");
        private final OutputStream stderr = new Output("stderr");
        private final InputStream stdin = new Input();

        /** Written and not yet taken, in the order of the writes to both streams. */
        private final Deque<Chunk> output = new ArrayDeque<>();

        private int queued;
        private byte[] input = new byte[0];
        private int inputPos;
        private boolean inputEnd;
        private boolean inputWanted;

        /** The guest knows that input is wanted. */
        private boolean inputAsked;

        private boolean closed;
        private boolean finished;
        private int exitCode;

        /** The guest knows the exit code. Used by its thread only. */
        private boolean exited;

        Run(Command command, String name, List<String> args, Map<String, String> env, String cwd) {
            this.command = Objects.requireNonNull(command);
            this.name = name;
            this.args = Collections.unmodifiableList(args);
            this.env = Collections.unmodifiableMap(env);
            this.cwd = cwd;
            thread = new Thread(this, "bashkit-command-" + name);
            thread.setDaemon(true);
        }

        @Override
        public void run() {
            int code = 1;
            byte[] message = null;
            try {
                code = command.run(this);
            } catch (Throwable e) {
                if (!isClosed()) {
                    // The exception can carry host details, as in Hooks.
                    LOG.log(System.Logger.Level.WARNING, "Bashkit command " + name + " failed", e);
                    message = (name + ": command failed\n").getBytes(UTF_8);
                }
            }
            synchronized (this) {
                if (message != null) {
                    append("stderr", message, 0, message.length);
                }
                exitCode = code;
                finished = true;
                notifyAll();
            }
        }

        /** The next event, waiting for one at most {@code waitMs}. */
        synchronized Wire.Writer next(int waitMs) {
            long deadline = System.nanoTime() + waitMs * 1_000_000L;
            while (true) {
                Chunk chunk = output.poll();
                if (chunk != null) {
                    queued -= chunk.len;
                    notifyAll();
                    return new Wire.Writer()
                            .str(chunk.stream)
                            .bytes(Arrays.copyOf(chunk.bytes, chunk.len));
                }
                if (finished) {
                    exited = true;
                    return new Wire.Writer().str("exit").u32(exitCode);
                }
                if (inputWanted && !inputAsked) {
                    inputAsked = true;
                    return new Wire.Writer().str("stdin");
                }
                long left = (deadline - System.nanoTime() + 999_999) / 1_000_000;
                if (left <= 0) {
                    return new Wire.Writer().str("wait");
                }
                try {
                    wait(left);
                } catch (InterruptedException e) {
                    // The exec was interrupted, which is for the guest's runtime to notice.
                    Thread.currentThread().interrupt();
                    return new Wire.Writer().str("wait");
                }
            }
        }

        synchronized void input(byte[] bytes) {
            input = bytes;
            inputPos = 0;
            inputEnd = bytes.length == 0;
            inputWanted = false;
            inputAsked = false;
            notifyAll();
        }

        synchronized void close() {
            closed = true;
            output.clear();
            queued = 0;
            notifyAll();
            if (!finished) {
                thread.interrupt();
            }
        }

        private synchronized boolean isClosed() {
            return closed;
        }

        /** Waits on the monitor, which the caller holds. */
        private void await() throws IOException {
            try {
                wait();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                checkOpen();
                throw new InterruptedIOException();
            }
        }

        private void checkOpen() throws IOException {
            if (closed) {
                throw new IOException("Broken pipe");
            }
            if (finished) {
                throw new IOException("the command has ended");
            }
        }

        private synchronized void write(String stream, byte[] b, int off, int len)
                throws IOException {
            checkOpen();
            while (len > 0) {
                while (queued == CAPACITY) {
                    await();
                    checkOpen();
                }
                int n = Math.min(len, CAPACITY - queued);
                append(stream, b, off, n);
                off += n;
                len -= n;
            }
        }

        /** Adds to the last chunk if it is of the same stream, so single bytes don't add up. */
        private void append(String stream, byte[] b, int off, int len) {
            Chunk last = output.peekLast();
            if (last == null || !last.stream.equals(stream)) {
                last = new Chunk(stream);
                output.add(last);
            }
            if (last.bytes.length - last.len < len) {
                int size = Math.max(last.len + len, last.bytes.length * 2);
                last.bytes = Arrays.copyOf(last.bytes, size);
            }
            System.arraycopy(b, off, last.bytes, last.len, len);
            last.len += len;
            queued += len;
            notifyAll();
        }

        private synchronized int read(byte[] b, int off, int len) throws IOException {
            if (len == 0) {
                return 0;
            }
            while (inputPos == input.length && !inputEnd) {
                checkOpen();
                inputWanted = true;
                notifyAll();
                await();
            }
            checkOpen();
            if (inputPos == input.length) {
                return -1;
            }
            int n = Math.min(len, input.length - inputPos);
            System.arraycopy(input, inputPos, b, off, n);
            inputPos += n;
            return n;
        }

        private synchronized int available() {
            return input.length - inputPos;
        }

        @Override
        public String name() {
            return name;
        }

        @Override
        public List<String> args() {
            return args;
        }

        @Override
        public Map<String, String> env() {
            return env;
        }

        @Override
        public String cwd() {
            return cwd;
        }

        @Override
        public InputStream stdin() {
            return stdin;
        }

        @Override
        public OutputStream stdout() {
            return stdout;
        }

        @Override
        public OutputStream stderr() {
            return stderr;
        }

        private final class Output extends OutputStream {
            private final String stream;

            Output(String stream) {
                this.stream = stream;
            }

            @Override
            public void write(int b) throws IOException {
                write(new byte[] {(byte) b}, 0, 1);
            }

            @Override
            public void write(byte[] b, int off, int len) throws IOException {
                Objects.checkFromIndexSize(off, len, b.length);
                Run.this.write(stream, b, off, len);
            }
        }

        private final class Input extends InputStream {
            @Override
            public int read() throws IOException {
                byte[] b = new byte[1];
                return read(b, 0, 1) < 0 ? -1 : b[0] & 0xFF;
            }

            @Override
            public int read(byte[] b, int off, int len) throws IOException {
                Objects.checkFromIndexSize(off, len, b.length);
                return Run.this.read(b, off, len);
            }

            @Override
            public int available() {
                return Run.this.available();
            }
        }
    }

    private static final class Chunk {
        private final String stream;
        private byte[] bytes = new byte[256];
        private int len;

        Chunk(String stream) {
            this.stream = stream;
        }
    }
}
