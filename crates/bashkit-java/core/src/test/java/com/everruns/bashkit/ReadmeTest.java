package com.everruns.bashkit;

import static org.junit.jupiter.api.Assertions.assertEquals;

import java.nio.file.Files;
import org.junit.jupiter.api.Test;

class ReadmeTest {

    @Test
    void usage() throws Exception {
        try (Bash bash = Bash.builder().build()) {
            ExecResult result = bash.exec("echo '{\"a\":[1,2,3]}' | jq '.a | add'");
            assertEquals(0, result.exitCode());
            assertEquals("6\n", result.stdout());
            assertEquals("", result.stderr());

            bash.exec("export NAME=bashkit; cd /tmp");
            assertEquals("bashkit /tmp\n", bash.exec("echo $NAME $(pwd)").stdout());

            Files.writeString(bash.root().resolve("tmp/data.csv"), "a,b\n1,2\n");
            assertEquals("2\n", bash.exec("wc -l < /tmp/data.csv").stdout());

            byte[] snapshot = bash.snapshot();
            bash.exec("rm -rf /tmp/*; unset NAME");
            bash.restoreSnapshot(snapshot);
            assertEquals("bashkit\ndata.csv\n", bash.exec("echo $NAME; ls /tmp").stdout());
        }
    }
}
