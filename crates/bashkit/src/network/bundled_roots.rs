//! Certificate roots for Linux images that ship none.

use super::client::error_with_causes;
use reqwest::{Certificate, Client};

/// The variable that names the host's certificate store, if one is set.
///
/// Same rule as `rustls-native-certs`, which reads only these when either is
/// set: `SSL_CERT_FILE` counts even when empty, `SSL_CERT_DIR` needs a path.
pub(super) fn configured_store() -> Option<&'static str> {
    if std::env::var_os("SSL_CERT_FILE").is_some() {
        // host-state-ok: the host picks its trust store
        return Some("SSL_CERT_FILE");
    }
    std::env::var_os("SSL_CERT_DIR") // host-state-ok: the host picks its trust store
        .filter(|dirs| std::env::split_paths(dirs).any(|dir| !dir.as_os_str().is_empty()))
        .map(|_| "SSL_CERT_DIR")
}

/// Build with the system's certificates, else with the bundled Mozilla roots.
///
/// The TLS verifier refuses to be created without any root, so in an image
/// without CA certificates (`node:slim`, `debian:slim`) every request failed,
/// plain `http://` included. The system store always wins when it has
/// certificates, which keeps private CAs working and removed ones distrusted.
///
/// THREAT[TM-NET-038]: a store the host named through `configured_store` is a
/// decision about trust, so a broken one is an error, never the bundled roots.
pub(super) fn build(
    configured_store: Option<&str>,
    build_client: impl Fn(Option<Vec<Certificate>>) -> reqwest::Result<Client>,
) -> std::result::Result<Client, String> {
    let err = match build_client(None) {
        Ok(client) => return Ok(client),
        Err(err) => error_with_causes(&err),
    };
    if let Some(variable) = configured_store {
        return Err(format!("{err} (certificate store set by {variable})"));
    }
    let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(|der| Certificate::from_der(der))
        .collect::<reqwest::Result<Vec<_>>>()
        .map_err(|e| error_with_causes(&e))?;
    // Any other build failure repeats here, so report the first one.
    build_client(Some(roots)).map_err(|_| err)
}

#[cfg(test)]
mod tests {
    use super::super::client::{build_client, install_default_crypto_provider};
    use super::*;
    use std::time::Duration;

    /// A build that fails the way an empty system store does, unless it is
    /// handed roots. The real empty store is covered in `js.yml`.
    fn build_without_system_certs(roots: Option<Vec<Certificate>>) -> reqwest::Result<Client> {
        install_default_crypto_provider();
        let roots = match roots {
            Some(roots) => roots,
            None => vec![Certificate::from_der(b"not a certificate")?],
        };
        Client::builder().tls_certs_only(roots).build()
    }

    #[test]
    fn missing_system_certs_fall_back_to_bundled_roots() {
        assert!(build_without_system_certs(None).is_err());
        build(None, build_without_system_certs).unwrap();
    }

    #[test]
    fn system_certs_win_over_bundled_roots() {
        install_default_crypto_provider();
        build(None, |roots| {
            assert!(
                roots.is_none(),
                "bundled roots used although the build works"
            );
            Client::builder().tls_certs_only([]).build()
        })
        .unwrap();
    }

    #[test]
    fn configured_cert_store_never_falls_back() {
        let err = build(Some("SSL_CERT_FILE"), build_without_system_certs).unwrap_err();
        assert!(err.contains("SSL_CERT_FILE"), "{err}");
    }

    /// Runs in a child process, because the variable is process-wide.
    #[test]
    fn empty_ssl_cert_file_is_a_clear_error() {
        const NAME: &str = "network::bundled_roots::tests::empty_ssl_cert_file_is_a_clear_error";
        if std::env::var_os("BASHKIT_TEST_EMPTY_CERTS").is_some() {
            let err = build_client(Duration::from_secs(1), None, true).unwrap_err();
            assert!(err.contains("No CA certificates were loaded"), "{err}");
            assert!(err.contains("SSL_CERT_FILE"), "{err}");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact"])
            .env("BASHKIT_TEST_EMPTY_CERTS", "1")
            .env("SSL_CERT_FILE", "/dev/null")
            .env_remove("SSL_CERT_DIR")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }
}
