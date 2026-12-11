package com.everruns.bashkit;

import java.time.Duration;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.Map;

/**
 * Bashkit's limits, named after its fields; unset ones keep the {@link ExecutionProfile} defaults. Sizes
 * are in bytes.
 */
public final class Limits {

    private final Map<String, Long> values;

    private Limits(Map<String, Long> values) {
        this.values = Collections.unmodifiableMap(new LinkedHashMap<>(values));
    }

    public static Builder builder() {
        return new Builder(Map.of());
    }

    public Builder toBuilder() {
        return new Builder(values);
    }

    /** Set values by Bashkit field name, durations in milliseconds. */
    Map<String, Long> values() {
        return values;
    }

    Limits merge(Limits other) {
        var merged = new LinkedHashMap<>(values);
        merged.putAll(other.values);
        return new Limits(merged);
    }

    @Override
    public boolean equals(Object o) {
        return o instanceof Limits && values.equals(((Limits) o).values);
    }

    @Override
    public int hashCode() {
        return values.hashCode();
    }

    @Override
    public String toString() {
        return values.toString();
    }

    public static final class Builder {
        private final Map<String, Long> values;

        private Builder(Map<String, Long> values) {
            this.values = new LinkedHashMap<>(values);
        }

        private Builder count(String name, long value) {
            if (value < 0) {
                throw new IllegalArgumentException(name + " must not be negative");
            }
            values.put(name, value);
            return this;
        }

        private Builder duration(String name, Duration value) {
            if (value.toMillis() < 1) {
                throw new IllegalArgumentException(name + " must be at least 1 ms");
            }
            values.put(name, value.toMillis());
            return this;
        }

        // Per exec: Bashkit's ExecutionLimits.
        public Builder timeout(Duration value) {
            return duration("timeout", value);
        }

        public Builder parserTimeout(Duration value) {
            return duration("parser_timeout", value);
        }

        public Builder maxCommands(long value) {
            return count("max_commands", value);
        }

        public Builder maxLoopIterations(long value) {
            return count("max_loop_iterations", value);
        }

        public Builder maxTotalLoopIterations(long value) {
            return count("max_total_loop_iterations", value);
        }

        public Builder maxFunctionDepth(long value) {
            return count("max_function_depth", value);
        }

        public Builder maxWorkUnits(long value) {
            return count("max_work_units", value);
        }

        public Builder maxAggregateInputBytes(long value) {
            return count("max_aggregate_input_bytes", value);
        }

        public Builder maxLiveIntermediateBytes(long value) {
            return count("max_live_intermediate_bytes", value);
        }

        public Builder maxInputBytes(long value) {
            return count("max_input_bytes", value);
        }

        public Builder maxAstDepth(long value) {
            return count("max_ast_depth", value);
        }

        public Builder maxParserOperations(long value) {
            return count("max_parser_operations", value);
        }

        public Builder maxStdoutBytes(long value) {
            return count("max_stdout_bytes", value);
        }

        public Builder maxStderrBytes(long value) {
            return count("max_stderr_bytes", value);
        }

        public Builder maxSubstDepth(long value) {
            return count("max_subst_depth", value);
        }

        public Builder maxSubshellDepth(long value) {
            return count("max_subshell_depth", value);
        }

        public Builder maxFileDescriptors(long value) {
            return count("max_file_descriptors", value);
        }

        public Builder maxHistoryEntries(long value) {
            return count("max_history_entries", value);
        }

        public Builder maxHistoryBytes(long value) {
            return count("max_history_bytes", value);
        }

        public Builder maxHistoryOutputBytes(long value) {
            return count("max_history_output_bytes", value);
        }

        public Builder maxWordSplitFields(long value) {
            return count("max_word_split_fields", value);
        }

        public Builder maxWordSplitBytes(long value) {
            return count("max_word_split_bytes", value);
        }

        public Builder maxBackgroundJobs(long value) {
            return count("max_background_jobs", value);
        }

        // Across execs: SessionLimits.
        public Builder maxTotalCommands(long value) {
            return count("max_total_commands", value);
        }

        public Builder maxExecCalls(long value) {
            return count("max_exec_calls", value);
        }

        // MemoryLimits.
        public Builder maxVariableCount(long value) {
            return count("max_variable_count", value);
        }

        public Builder maxTotalVariableBytes(long value) {
            return count("max_total_variable_bytes", value);
        }

        public Builder maxArrayEntries(long value) {
            return count("max_array_entries", value);
        }

        public Builder maxFunctionCount(long value) {
            return count("max_function_count", value);
        }

        public Builder maxFunctionBodyBytes(long value) {
            return count("max_function_body_bytes", value);
        }

        // FsLimits; a caller-supplied root has only the ones set here.
        public Builder maxTotalBytes(long value) {
            return count("max_total_bytes", value);
        }

        public Builder maxFileSize(long value) {
            return count("max_file_size", value);
        }

        public Builder maxFileCount(long value) {
            return count("max_file_count", value);
        }

        public Builder maxDirCount(long value) {
            return count("max_dir_count", value);
        }

        public Builder maxPathDepth(long value) {
            return count("max_path_depth", value);
        }

        public Builder maxFilenameLength(long value) {
            return count("max_filename_length", value);
        }

        public Builder maxPathLength(long value) {
            return count("max_path_length", value);
        }

        // HttpLimits.
        public Builder httpTimeout(Duration value) {
            return duration("http_timeout", value);
        }

        public Builder httpMaxResponseBytes(long value) {
            return count("http_max_response_bytes", value);
        }

        // Monty.
        public Builder pythonMaxDuration(Duration value) {
            return duration("python_max_duration", value);
        }

        public Builder pythonMaxMemory(long value) {
            return count("python_max_memory", value);
        }

        public Builder pythonMaxCallDepth(long value) {
            return count("python_max_call_depth", value);
        }

        // ZapCode.
        public Builder typescriptMaxDuration(Duration value) {
            return duration("typescript_max_duration", value);
        }

        public Builder typescriptMaxMemory(long value) {
            return count("typescript_max_memory", value);
        }

        public Builder typescriptMaxCallDepth(long value) {
            return count("typescript_max_call_depth", value);
        }

        public Builder typescriptMaxAllocations(long value) {
            return count("typescript_max_allocations", value);
        }

        public Limits build() {
            return new Limits(values);
        }
    }
}
