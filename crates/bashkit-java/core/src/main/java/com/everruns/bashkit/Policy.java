package com.everruns.bashkit;

import java.time.Duration;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.TreeSet;

/**
 * What a {@link Bash} may do. Nothing outside the shell is reachable unless granted: HTTP and the
 * {@code python}, {@code typescript} and {@code git} commands. Grants add up; there are no deny
 * rules. Secrets appear by name only, so a policy is safe to log.
 */
public final class Policy {

    private static final String DEFAULT_USERNAME = "sandbox";

    private final ExecutionProfile profile;
    private final List<String> commands;
    private final List<HttpAccess> http;
    private final Limits limits;
    private final Map<String, String> env;
    private final String cwd;
    private final String username;
    private final String hostname;

    private Policy(Builder b) {
        profile = b.profile;
        commands = b.commands == null ? List.of("*") : List.copyOf(b.commands);
        http = List.copyOf(b.http);
        limits = b.limits;
        env = Collections.unmodifiableMap(new LinkedHashMap<>(b.env));
        cwd = b.cwd;
        username = b.username;
        hostname = b.hostname;
    }

    public static Builder builder() {
        return new Builder();
    }

    public Builder toBuilder() {
        var b = new Builder();
        b.profile = profile;
        b.commands = commands.equals(List.of("*")) ? null : new ArrayList<>(commands);
        b.http.addAll(http);
        b.limits = limits;
        b.env.putAll(env);
        b.cwd = cwd;
        b.username = username;
        b.hostname = hostname;
        return b;
    }

    public ExecutionProfile profile() {
        return profile;
    }

    /** The commands the shell has; {@code *} is every built-in one. */
    public List<String> commands() {
        return commands;
    }

    public List<HttpAccess> http() {
        return http;
    }

    public Limits limits() {
        return limits;
    }

    public Map<String, String> env() {
        return env;
    }

    /** The working directory, or {@code null} for the user's home. */
    public String cwd() {
        return cwd;
    }

    public String username() {
        return username;
    }

    /** The host name, or {@code null} for Bashkit's default. */
    public String hostname() {
        return hostname;
    }

    static String requireNonEmpty(String value, String name) {
        if (value == null || value.isEmpty()) {
            throw new IllegalArgumentException(name + " must not be empty");
        }
        return value;
    }

    /** The secret names {@link Bash.Builder#secrets} must resolve. */
    public Set<String> secretNames() {
        var names = new TreeSet<String>();
        http.stream()
                .map(HttpAccess::credential)
                .filter(Objects::nonNull)
                .forEach(c -> names.add(c.secretName()));
        return Collections.unmodifiableSet(names);
    }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof Policy)) {
            return false;
        }
        Policy p = (Policy) o;
        return profile == p.profile
                && commands.equals(p.commands)
                && http.equals(p.http)
                && limits.equals(p.limits)
                && env.equals(p.env)
                && Objects.equals(cwd, p.cwd)
                && username.equals(p.username)
                && Objects.equals(hostname, p.hostname);
    }

    @Override
    public int hashCode() {
        return Objects.hash(profile, commands, http, limits, env, cwd, username, hostname);
    }

    @Override
    public String toString() {
        var s = new StringBuilder("Policy{profile=").append(profile);
        s.append(", commands=").append(commands);
        if (!http.isEmpty()) {
            s.append(", http=").append(http);
        }
        if (!limits.values().isEmpty()) {
            s.append(", limits=").append(limits);
        }
        if (!env.isEmpty()) {
            s.append(", env=").append(env.keySet());
        }
        s.append(", username=").append(username);
        if (cwd != null) {
            s.append(", cwd=").append(cwd);
        }
        if (hostname != null) {
            s.append(", hostname=").append(hostname);
        }
        return s.append('}').toString();
    }

    public static final class Builder {
        private ExecutionProfile profile = ExecutionProfile.STANDARD;
        private List<String> commands;
        private final List<HttpAccess> http = new ArrayList<>();
        private Limits limits = Limits.builder().build();
        private final Map<String, String> env = new LinkedHashMap<>();
        private String cwd;
        private String username = DEFAULT_USERNAME;
        private String hostname;

        private Builder() {}

        public Builder allow(HttpAccess access) {
            http.add(Objects.requireNonNull(access));
            return this;
        }

        /**
         * Limits the shell to these commands, {@code *} being every built-in one; {@code python},
         * {@code typescript} and {@code git} only exist when named, and naming one of their
         * commands, such as {@code node}, brings all of them.
         */
        public Builder commands(String... names) {
            if (commands == null) {
                commands = new ArrayList<>();
            }
            for (String name : names) {
                String n = requireNonEmpty(name, "command");
                if (!commands.contains(n)) {
                    commands.add(n);
                }
            }
            return this;
        }

        public Builder profile(ExecutionProfile profile) {
            this.profile = Objects.requireNonNull(profile);
            return this;
        }

        /** Sets the given limits, keeping the others. */
        public Builder limits(Limits limits) {
            this.limits = this.limits.merge(limits);
            return this;
        }

        /** Wall-clock limit for each {@link Bash#exec(String)}, the profile's by default. */
        public Builder timeout(Duration timeout) {
            return limits(Limits.builder().timeout(timeout).build());
        }

        public Builder env(String name, String value) {
            env.put(requireNonEmpty(name, "name"), Objects.requireNonNull(value));
            return this;
        }

        public Builder cwd(String cwd) {
            this.cwd = requireNonEmpty(cwd, "cwd");
            return this;
        }

        /** The user name, one path segment; {@code $HOME} is {@code /home/<username>}. */
        public Builder username(String username) {
            requireNonEmpty(username, "username");
            // THREAT[TM-FS-020]: Bash creates <root>/home/<username>.
            if (username.equals(".")
                    || username.equals("..")
                    || username.chars().anyMatch(c -> c == '/' || c == '\\' || c == 0)) {
                throw new IllegalArgumentException("username must be one path segment");
            }
            this.username = username;
            return this;
        }

        public Builder hostname(String hostname) {
            this.hostname = requireNonEmpty(hostname, "hostname");
            return this;
        }

        public Policy build() {
            return new Policy(this);
        }
    }
}
