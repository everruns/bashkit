package com.everruns.bashkit;

import java.io.InputStream;
import java.io.OutputStream;
import java.util.List;
import java.util.Map;

/**
 * A shell command implemented in Java, registered with {@link Bash.Builder#command}.
 *
 * <p>Its output reaches the shell while it runs. In {@code list | head -5} the command stops once
 * {@code head} has its lines: the next write throws an {@link java.io.IOException} and the thread
 * is interrupted, as also when the script times out. Such an exception needs no handling.
 *
 * <p>Each run has a daemon thread of its own, so runs of one command can overlap, thread locals of
 * the thread calling {@link Bash#exec} aren't there, and what the command shares has to be
 * thread-safe. A command can't call back into the same {@link Bash}. One that ignores interrupts
 * goes on after the shell has left it.
 */
@FunctionalInterface
public interface Command {

    /**
     * Runs the command and returns its exit code. If it throws, the exit code is 1 and the script
     * sees only {@code name: command failed}; the exception goes to the {@link System.Logger}
     * named {@code com.everruns.bashkit.Commands}.
     */
    int run(Context context) throws Exception;

    /** One run of a command. */
    interface Context {

        String name();

        /** The arguments, without the name. */
        List<String> args();

        /** The exported environment, with assignments before the command. */
        Map<String, String> env();

        /** The shell's working directory, a path in the shell's file system. */
        String cwd();

        /** The input, read from the shell as the command asks for it. */
        InputStream stdin();

        /**
         * The output. A write returns once its bytes fit in a buffer of 4 KiB, so nothing has to
         * be flushed here, but a {@link java.io.Writer} around it does.
         */
        OutputStream stdout();

        OutputStream stderr();
    }
}
