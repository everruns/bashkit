package com.everruns.bashkit;

import java.util.Objects;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * A grant to send HTTP requests to URLs under {@code url}: scheme, host and port match exactly, and
 * the path is a prefix ending at a segment. {@code *.example.com} matches every subdomain, and
 * {@code *} any URL.
 */
public final class HttpAccess {

    private static final Pattern URL =
            Pattern.compile(
                    "(https?)://(\\*\\.)?([A-Za-z0-9-]+(?:\\.[A-Za-z0-9-]+)*|\\[[0-9A-Fa-f:.]+\\])"
                            + "(?::(\\d{1,5}))?(/[^?#\\s]*)?");

    private final String url;
    private final Access access;
    private final boolean privateIps;
    private final Credential credential;

    private HttpAccess(String url, Access access, boolean privateIps, Credential credential) {
        this.url = url;
        this.access = access;
        this.privateIps = privateIps;
        this.credential = credential;
    }

    public static HttpAccess readOnly(String url) {
        return of(url, Access.READ_ONLY);
    }

    public static HttpAccess readWrite(String url) {
        return of(url, Access.READ_WRITE);
    }

    public static HttpAccess full(String url) {
        return of(url, Access.FULL);
    }

    static HttpAccess of(String url, Access access) {
        return new HttpAccess(check(url), Objects.requireNonNull(access), false, null);
    }

    /** Authenticates every request to this URL, any method; the URL needs an exact host. */
    public HttpAccess withCredential(Credential credential) {
        Objects.requireNonNull(credential);
        if (url.equals("*") || url.contains("://*.")) {
            throw new IllegalArgumentException("a credential needs an exact host: " + url);
        }
        return new HttpAccess(url, access, privateIps, credential);
    }

    /** Also allows private IPs (loopback, private and link-local), blocked by default. */
    public HttpAccess withPrivateIps() {
        return new HttpAccess(url, access, true, credential);
    }

    public String url() {
        return url;
    }

    public Access access() {
        return access;
    }

    public boolean privateIps() {
        return privateIps;
    }

    /** The credential, or {@code null}. */
    public Credential credential() {
        return credential;
    }

    private static String check(String url) {
        if (url.equals("*")) {
            return url;
        }
        Matcher m = URL.matcher(url);
        if (!m.matches() || (m.group(4) != null && !validPort(m.group(4)))) {
            throw new IllegalArgumentException(
                    "expected * or scheme://host[:port][/path], e.g. https://api.github.com: "
                            + url);
        }
        return url;
    }

    static boolean validPort(String port) {
        int p = Integer.parseInt(port);
        return p > 0 && p < 65536;
    }

    @Override
    public boolean equals(Object o) {
        if (!(o instanceof HttpAccess)) {
            return false;
        }
        HttpAccess h = (HttpAccess) o;
        return url.equals(h.url)
                && access == h.access
                && privateIps == h.privateIps
                && Objects.equals(credential, h.credential);
    }

    @Override
    public int hashCode() {
        return Objects.hash(url, access, privateIps, credential);
    }

    @Override
    public String toString() {
        return "http "
                + url
                + " "
                + access
                + (privateIps ? " +private" : "")
                + (credential != null ? " " + credential : "");
    }
}
