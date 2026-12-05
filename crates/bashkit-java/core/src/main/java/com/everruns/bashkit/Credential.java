package com.everruns.bashkit;

import java.util.Locale;
import java.util.Objects;

/**
 * How a grant authenticates. It holds the name of a secret, never its value; {@link
 * Bash.Builder#secrets} resolves it.
 */
public final class Credential {

    public enum Type {
        BEARER,
        HEADER,
        BASIC
    }

    private final Type type;
    private final String secretName;
    private final String header;
    private final String user;
    private final String placeholder;

    private Credential(
            Type type, String secretName, String header, String user, String placeholder) {
        this.type = type;
        this.secretName = Policy.requireNonEmpty(secretName, "secretName");
        this.header = header;
        this.user = user;
        this.placeholder = placeholder;
    }

    /** {@code Authorization: Bearer <secret>}. */
    public static Credential bearer(String secretName) {
        return new Credential(Type.BEARER, secretName, null, null, null);
    }

    /** {@code <header>: <secret>}. */
    public static Credential header(String header, String secretName) {
        return new Credential(
                Type.HEADER, secretName, Policy.requireNonEmpty(header, "header"), null, null);
    }

    /** {@code Authorization: Basic <user:secret>}. */
    public static Credential basic(String user, String secretName) {
        return new Credential(
                Type.BASIC, secretName, null, Policy.requireNonEmpty(user, "user"), null);
    }

    /** Gives the script a placeholder in {@code $envVar}, swapped for the secret on the wire. */
    public Credential withPlaceholder(String envVar) {
        if (type != Type.BEARER && type != Type.HEADER) {
            throw new IllegalArgumentException("only bearer and header credentials take one");
        }
        return new Credential(
                type, secretName, header, user, Policy.requireNonEmpty(envVar, "envVar"));
    }

    public Type type() {
        return type;
    }

    public String secretName() {
        return secretName;
    }

    /** The header name of a {@link Type#HEADER} credential, otherwise {@code null}. */
    public String headerName() {
        return header;
    }

    /** The user of a {@link Type#BASIC} credential, otherwise {@code null}. */
    public String user() {
        return user;
    }

    /** The placeholder variable, or {@code null}. */
    public String placeholder() {
        return placeholder;
    }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof Credential)) {
            return false;
        }
        Credential c = (Credential) o;
        return type == c.type
                && secretName.equals(c.secretName)
                && Objects.equals(header, c.header)
                && Objects.equals(user, c.user)
                && Objects.equals(placeholder, c.placeholder);
    }

    @Override
    public int hashCode() {
        return Objects.hash(type, secretName, header, user, placeholder);
    }

    @Override
    public String toString() {
        return type.name().toLowerCase(Locale.ROOT)
                + "("
                + (header != null ? header + ", " : "")
                + (user != null ? user + ", " : "")
                + secretName
                + (placeholder != null ? ", $" + placeholder : "")
                + ")";
    }
}
