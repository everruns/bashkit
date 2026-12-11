package com.everruns.bashkit;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.roastedroot.zerofs.Configuration;
import io.roastedroot.zerofs.ZeroFs;
import java.nio.file.FileSystem;
import java.nio.file.Files;
import org.junit.jupiter.api.Test;

class FsLimitsTest {

    private static Bash bash(Limits limits) {
        return Bash.builder().limits(limits).build();
    }

    // 2.4 MB in appends: one command's output is capped below the profile's 2 MB file size.
    private static final String GROW =
            "for i in $(seq 1 12); do head -c 200000 /dev/zero >> /tmp/f || exit 1; done";

    private static void fails(Bash bash, String script, String message) {
        var got = bash.exec(script);
        assertNotEquals(0, got.exitCode(), got::toString);
        assertTrue(got.stderr().contains(message), got::toString);
    }

    @Test
    void eachLimit() {
        try (var bash = bash(Limits.builder().maxFileSize(100).build())) {
            fails(bash, "head -c 200 /dev/zero > /tmp/f", "file too large");
            fails(
                    bash,
                    "head -c 60 /dev/zero > /tmp/f; head -c 60 /dev/zero >> /tmp/f",
                    "too large");
        }
        try (var bash = bash(Limits.builder().maxTotalBytes(1000).build())) {
            assertEquals(0, bash.exec("head -c 600 /dev/zero > /tmp/a").exitCode());
            fails(bash, "head -c 600 /dev/zero > /tmp/b", "filesystem full");
        }
        try (var bash = bash(Limits.builder().maxFileCount(3).build())) {
            fails(bash, "for i in 1 2 3 4 5; do touch /tmp/f$i || exit 1; done", "too many files");
        }
        try (var bash = bash(Limits.builder().maxDirCount(5).build())) {
            fails(bash, "mkdir -p /tmp/a/b/c/d/e/f", "too many directories");
        }
        try (var bash = bash(Limits.builder().maxPathDepth(4).build())) {
            fails(bash, "mkdir -p /tmp/a/b/c/d", "path too deep");
        }
        try (var bash = bash(Limits.builder().maxFilenameLength(10).build())) {
            fails(bash, "touch /tmp/abcdefghijklmnop", "filename too long");
        }
        try (var bash = bash(Limits.builder().maxPathLength(20).build())) {
            fails(bash, "touch /tmp/abcdefghijklmnopqrstu", "path too long");
        }
    }

    @Test
    void movedDirectoriesKeepTheDepthLimit() {
        try (var bash = bash(Limits.builder().maxPathDepth(4).build())) {
            assertEquals(0, bash.exec("mkdir -p /tmp/a/b /tmp/x/y").exitCode());
            fails(bash, "mv /tmp/a /tmp/x/y/", "path too deep");
        }
    }

    @Test
    void everyPathIsValidatedNotOnlyTheWrittenOne() throws Exception {
        try (var bash = bash(Limits.builder().maxPathDepth(4).build())) {
            // Java's own writes are not checked, so a too-deep file can exist.
            var deep = bash.root().resolve("tmp/a/b/c/d");
            Files.createDirectories(deep);
            Files.write(deep.resolve("f"), new byte[] {'x'});
            fails(bash, "cp /tmp/a/b/c/d/f /tmp/x", "path too deep");
            fails(bash, "cat /tmp/a/b/c/d/f", "path too deep");
            fails(bash, "rm /tmp/a/b/c/d/f", "path too deep");
            assertTrue(Files.exists(deep.resolve("f")));
        }
    }

    @Test
    void symlinksAreCheckedAtTheirStoredSize() {
        // WASI stores `/c` from `/tmp/a/b` as `../../../c`: 10 bytes, not 2.
        try (var bash = bash(Limits.builder().maxFileSize(5).build())) {
            assertEquals(0, bash.exec("mkdir -p /tmp/a/b").exitCode());
            fails(bash, "ln -s /c /tmp/a/b/l", "file too large");
            assertEquals(0, bash.exec("ln -s c /tmp/a/b/m").exitCode());
        }
    }

    @Test
    void writesThroughASymlinkCountTheTarget() {
        try (var bash = bash(Limits.builder().maxTotalBytes(1000).build())) {
            assertEquals(0, bash.exec("head -c 600 /dev/zero > /tmp/t; ln -s t /tmp/l").exitCode());
            var got = bash.exec("head -c 600 /dev/zero > /tmp/l; head -c 300 /dev/zero >> /tmp/l");
            assertEquals(0, got.exitCode(), got::toString);
            fails(bash, "head -c 200 /dev/zero >> /tmp/l", "filesystem full");
        }
    }

    @Test
    void concurrentJobsCannotOvershootTheCounts() {
        try (var bash = bash(Limits.builder().maxFileCount(3).maxDirCount(3).build())) {
            bash.exec("for i in 1 2 3 4 5 6 7 8; do touch /tmp/f$i & mkdir /tmp/d$i & done; wait");
            var files = bash.exec("ls /tmp | grep -c '^f'").stdout().trim();
            var dirs = bash.exec("ls /tmp | grep -c '^d'").stdout().trim();
            assertTrue(Integer.parseInt(files) <= 3, files);
            assertTrue(Integer.parseInt(dirs) <= 3, dirs);
        }
    }

    @Test
    void theProfileLimitsTheDefaultRoot() {
        try (var bash = Bash.builder().profile(ExecutionProfile.HARDENED).build()) {
            fails(bash, GROW, "file too large");
        }
    }

    @Test
    void freedSpaceAndJavaWritesCount() throws Exception {
        try (var bash = bash(Limits.builder().maxTotalBytes(1000).build())) {
            assertEquals(0, bash.exec("head -c 600 /dev/zero > /tmp/a; rm /tmp/a").exitCode());
            assertEquals(0, bash.exec("head -c 600 /dev/zero > /tmp/b").exitCode());
            Files.delete(bash.root().resolve("tmp/b"));
            Files.write(bash.root().resolve("tmp/java"), new byte[600]);
            fails(bash, "head -c 600 /dev/zero > /tmp/c", "filesystem full");
        }
    }

    @Test
    void restoreChecksTheLimits() throws Exception {
        byte[] snapshot;
        try (var bash = Bash.builder().build()) {
            bash.exec("head -c 600 /dev/zero > /tmp/a; head -c 600 /dev/zero > /tmp/b");
            snapshot = bash.snapshot();
        }
        try (var bash = bash(Limits.builder().maxTotalBytes(1000).build())) {
            bash.exec("echo keep > /tmp/keep");
            assertThrows(IllegalArgumentException.class, () -> bash.restoreSnapshot(snapshot));
            assertEquals("keep\n", bash.exec("cat /tmp/keep").stdout());
            assertFalse(Files.exists(bash.root().resolve("tmp/a")));
        }
    }

    @Test
    void aCallerSuppliedRootHasOnlyTheLimitsSet() throws Exception {
        try (FileSystem fs =
                ZeroFs.newFileSystem(
                        Configuration.unix().toBuilder().setAttributeViews("unix").build())) {
            var root = fs.getPath("/");
            try (var bash =
                    Bash.builder().fileSystem(root).profile(ExecutionProfile.HARDENED).build()) {
                assertEquals(0, bash.exec(GROW).exitCode());
                assertEquals(2_400_000, Files.size(root.resolve("tmp/f")));
            }
            try (var bash =
                    Bash.builder()
                            .fileSystem(root)
                            .limits(Limits.builder().maxFileSize(100).build())
                            .build()) {
                fails(bash, "head -c 200 /dev/zero > /tmp/g", "file too large");
            }
        }
    }
}
