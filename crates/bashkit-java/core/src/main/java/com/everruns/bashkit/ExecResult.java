package com.everruns.bashkit;

/** Outcome of {@link Bash#exec(String)}. */
public final class ExecResult {
    private final int exitCode;
    private final String stdout;
    private final String stderr;

    ExecResult(int exitCode, String stdout, String stderr) {
        this.exitCode = exitCode;
        this.stdout = stdout;
        this.stderr = stderr;
    }

    public int exitCode() {
        return exitCode;
    }

    public String stdout() {
        return stdout;
    }

    public String stderr() {
        return stderr;
    }

    public boolean success() {
        return exitCode == 0;
    }

    @Override
    public String toString() {
        return "ExecResult{exitCode="
                + exitCode
                + ", stdout="
                + stdout
                + ", stderr="
                + stderr
                + "}";
    }
}
