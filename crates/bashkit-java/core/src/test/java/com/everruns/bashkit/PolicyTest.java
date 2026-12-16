package com.everruns.bashkit;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.time.Duration;
import java.util.List;
import java.util.Map;
import java.util.Set;
import org.junit.jupiter.api.Test;

class PolicyTest {

    @Test
    void defaults() {
        Policy policy = Policy.builder().build();
        assertEquals(ExecutionProfile.STANDARD, policy.profile());
        assertEquals(List.of("*"), policy.commands());
        assertTrue(policy.http().isEmpty());
        assertEquals("sandbox", policy.username());
    }

    @Test
    void usernameIsOneSegment() {
        for (String name : List.of(".", "..", "../x", "a/b", "a\\b", "a\0b")) {
            assertThrows(
                    IllegalArgumentException.class, () -> Policy.builder().username(name), name);
        }
        assertEquals("a.b-c_d", Policy.builder().username("a.b-c_d").build().username());
    }

    @Test
    void commandsAddUp() {
        assertEquals(
                List.of("ls", "cat"),
                Policy.builder().commands("ls").commands("cat", "ls").build().commands());
        assertEquals(
                List.of("*", "python"),
                Policy.builder().commands("*", "python").build().commands());
        assertThrows(IllegalArgumentException.class, () -> Policy.builder().commands(""));
    }

    @Test
    void urls() {
        for (String url :
                List.of(
                        "*",
                        "https://api.github.com",
                        "https://api.github.com/repos/",
                        "http://localhost:8080/v1",
                        "https://*.example.com",
                        "http://[::1]:8080")) {
            assertEquals(url, HttpAccess.full(url).url());
        }
        for (String url :
                List.of(
                        "github.com",
                        "ftp://github.com",
                        "https://",
                        "https://a.com:0",
                        "https://a.com:70000",
                        "https://a.com/x?y=1",
                        "https://a.*.com",
                        "https://user@a.com")) {
            assertThrows(IllegalArgumentException.class, () -> HttpAccess.full(url), url);
        }
    }

    @Test
    void credentials() {
        assertThrows(
                IllegalArgumentException.class,
                () -> HttpAccess.full("*").withCredential(Credential.bearer("T")));
        assertThrows(
                IllegalArgumentException.class,
                () -> Credential.basic("u", "P").withPlaceholder("VAR"));
        assertThrows(IllegalArgumentException.class, () -> Credential.header("", "K"));
    }

    @Test
    void valuesAndSecretNames() {
        Policy policy =
                Policy.builder()
                        .allow(
                                HttpAccess.readOnly("https://api.github.com")
                                        .withCredential(Credential.bearer("GITHUB_TOKEN")))
                        .allow(
                                HttpAccess.readWrite("https://example.com/api/")
                                        .withCredential(Credential.basic("me", "API_PASSWORD")))
                        .timeout(Duration.ofSeconds(5))
                        .limits(Limits.builder().maxCommands(10).build())
                        .env("A", "b")
                        .build();
        assertEquals(Set.of("API_PASSWORD", "GITHUB_TOKEN"), policy.secretNames());
        assertEquals(policy, policy.toBuilder().build());
        assertEquals(policy.hashCode(), policy.toBuilder().build().hashCode());
        assertNotEquals(policy, policy.toBuilder().commands("ls").build());
        assertEquals(Map.of("timeout", 5000L, "max_commands", 10L), policy.limits().values());
        assertTrue(policy.toString().contains("GITHUB_TOKEN"), policy::toString);
    }

    @Test
    void limitsMerge() {
        Policy policy =
                Policy.builder()
                        .limits(
                                Limits.builder()
                                        .maxCommands(10)
                                        .timeout(Duration.ofSeconds(1))
                                        .build())
                        .limits(Limits.builder().maxCommands(20).build())
                        .build();
        assertEquals(Map.of("max_commands", 20L, "timeout", 1000L), policy.limits().values());
        assertThrows(IllegalArgumentException.class, () -> Limits.builder().maxCommands(-1));
        assertThrows(IllegalArgumentException.class, () -> Limits.builder().timeout(Duration.ZERO));
    }
}
