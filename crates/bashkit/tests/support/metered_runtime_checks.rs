//! Shared checks for test binaries that install a non-default metering global
//! allocator (`custom_allocator_tests.rs`, `manual_meter_hook_tests.rs`).
//! Each binary picks its own `#[global_allocator]`; these bodies prove Monty
//! and ZapCode accept it (`ensure_metering`/`allocator_installed`) and still
//! enforce per-run memory limits.

#[cfg(feature = "python")]
pub mod python {
    use bashkit::{Bash, PythonLimits};
    use std::time::Duration;

    fn tenant(limit_mib: usize) -> Bash {
        Bash::builder()
            .python_with_limits(
                PythonLimits::default()
                    .max_memory(limit_mib * 1024 * 1024)
                    .max_duration(Duration::from_secs(20)),
            )
            .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1")
            .build()
    }

    /// `python3` runs at all only when `ensure_metering()` succeeded.
    pub async fn runs() {
        let r = tenant(32)
            .exec("python3 -c \"print(sum(range(10)))\"")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0, "stderr: {}", r.stderr);
        assert_eq!(r.stdout, "45\n");
    }

    pub async fn memory_limit_raises_memory_error() {
        let r = tenant(16)
            .exec("python3 -c \"x = 'a' * (64 * 1024 * 1024)\"")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0);
        assert!(r.stderr.contains("MemoryError"), "stderr: {}", r.stderr);
    }

    /// One tenant over its limit does not fail its neighbours.
    pub async fn tenants_are_isolated() {
        let small: Vec<_> = (0..4)
            .map(|_| {
                tokio::spawn(async {
                    tenant(16)
                        .exec("python3 -c \"x = [0] * 100000; print(len(str(len(x))))\"")
                        .await
                        .unwrap()
                })
            })
            .collect();
        let big = tenant(8)
            .exec("python3 -c \"x = 'a' * (32 * 1024 * 1024)\"")
            .await
            .unwrap();
        assert!(big.stderr.contains("MemoryError"), "stderr: {}", big.stderr);
        for h in small {
            let r = h.await.unwrap();
            assert_eq!(r.exit_code, 0, "stderr: {}", r.stderr);
            assert_eq!(r.stdout, "6\n");
        }
    }
}

#[cfg(feature = "typescript")]
pub mod typescript {
    use bashkit::{Bash, TypeScriptLimits};
    use std::time::Duration;

    fn bash_ts() -> Bash {
        Bash::builder()
            .typescript_with_limits(
                TypeScriptLimits::default()
                    .max_duration(Duration::from_secs(10))
                    .max_memory(4 * 1024 * 1024),
            )
            .build()
    }

    pub async fn runs() {
        let r = bash_ts()
            .exec("ts -c \"console.log(6 * 7)\"")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0, "stderr: {}", r.stderr);
        assert_eq!(r.stdout, "42\n");
    }

    pub async fn memory_limit_stops_growth() {
        let r = bash_ts()
            .exec("ts -c \"let s = 'a'; while (true) { s = s + s; }\"")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0, "stdout: {}", r.stdout);
    }
}
