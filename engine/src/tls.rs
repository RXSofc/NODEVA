//! Phase 6 opt-in HTTPS: rustls server config backed by a locally
//! generated self-signed certificate.
//!
//! Lifecycle: on first start with `tls_enabled`, an ECDSA P-256
//! keypair + self-signed cert (SANs: `localhost`, `127.0.0.1`, `::1`)
//! is generated with rcgen and written to `<data_dir>/tls/cert.pem`
//! + `key.pem`. The directory is created 0700 and the key 0600 on
//! Unix (Android app-private storage is already per-app sandboxed).
//! Later starts reuse the stored pair, so the SHA-256 fingerprint
//! exposed in the status API is stable for out-of-band verification
//! ("the browser warning shows this fingerprint = it's really my
//! phone"). Deleting the folder rotates the certificate.
//!
//! A corrupt/unparseable stored pair is a hard start error, never a
//! silent regeneration: silently changing the fingerprint would
//! defeat the verification story. The operator deletes the folder
//! explicitly to rotate.
//!
//! No custom crypto: rustls (ring provider) does TLS, rcgen/ring
//! generates the keypair, and the fingerprint is the in-tree
//! test-vector-verified SHA-256 (content hash, not a password hash).

use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Runtime TLS facts surfaced in the status API.
#[derive(Debug, Clone)]
pub struct TlsRuntime {
    pub port: u16,
    /// Lowercase hex SHA-256 of the DER certificate.
    pub fingerprint_sha256: String,
    pub cert_path: PathBuf,
}

pub struct TlsSetup {
    pub runtime: TlsRuntime,
    pub acceptor: tokio_rustls::TlsAcceptor,
}

/// Load the stored cert/key from `<data_dir>/tls/`, generating and
/// persisting them on first use, and build the rustls acceptor.
pub fn setup(data_dir: &Path, port: u16) -> Result<TlsSetup, String> {
    let dir = data_dir.join("tls");
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    let (cert_pem, key_pem) = if cert_path.is_file() && key_path.is_file() {
        let cert = std::fs::read(&cert_path)
            .map_err(|e| format!("tls: cannot read {}: {e}", cert_path.display()))?;
        let key = std::fs::read(&key_path)
            .map_err(|e| format!("tls: cannot read {}: {e}", key_path.display()))?;
        (cert, key)
    } else if cert_path.exists() || key_path.exists() {
        return Err(format!(
            "tls: incomplete certificate pair in {} (need both cert.pem and key.pem; delete the folder to regenerate)",
            dir.display()
        ));
    } else {
        let (cert_pem, key_pem) = generate_self_signed()?;
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("tls: cannot create {}: {e}", dir.display()))?;
        restrict_dir(&dir);
        write_private(&cert_path, cert_pem.as_bytes())?;
        write_private(&key_path, key_pem.as_bytes())?;
        (cert_pem.into_bytes(), key_pem.into_bytes())
    };

    let certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut cert_pem.as_slice())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("tls: cannot parse {}: {e}", cert_path.display()))?;
    if certs.is_empty() {
        return Err(format!("tls: no certificate in {}", cert_path.display()));
    }
    let fingerprint = crate::cloud::hash::sha256_hex(certs[0].as_ref());
    let key: PrivateKeyDer<'static> =
        rustls_pemfile::private_key(&mut key_pem.as_slice())
            .map_err(|e| format!("tls: cannot parse {}: {e}", key_path.display()))?
            .ok_or_else(|| format!("tls: no private key in {}", key_path.display()))?;

    // ring provider chosen deliberately over aws-lc-rs: far smaller
    // and cross-compiles to Android with the NDK clang alone (no
    // cmake/go). The deprecation is about post-quantum key exchange,
    // not a security flaw in the classical suites used here.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls: protocol config: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("tls: certificate/key mismatch: {e}"))?;
    // HTTP/1.1 only, matching the plain-HTTP listener.
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];

    Ok(TlsSetup {
        runtime: TlsRuntime { port, fingerprint_sha256: fingerprint, cert_path },
        acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(server_config)),
    })
}

fn generate_self_signed() -> Result<(String, String), String> {
    let mut params = rcgen::CertificateParams::new(vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ])
    .map_err(|e| format!("tls: certificate params: {e}"))?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "NODEVA");
    // Validity: from last year (tolerates a skewed device clock) to
    // ten years out. Self-signed + fingerprint pinning is the trust
    // model, so a long validity is deliberate; rotation = delete the
    // tls folder and re-verify the new fingerprint.
    let year = current_year();
    params.not_before = rcgen::date_time_ymd(year - 1, 1, 1);
    params.not_after = rcgen::date_time_ymd(year + 10, 1, 1);
    let key_pair = rcgen::KeyPair::generate().map_err(|e| format!("tls: keygen: {e}"))?;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("tls: self-sign: {e}"))?;
    Ok((cert.pem(), key_pair.serialize_pem()))
}

fn current_year() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Civil-from-days (Howard Hinnant's algorithm), year only.
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    (yoe + era * 400) as i32
}

#[cfg(unix)]
fn restrict_dir(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_dir(_dir: &Path) {}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    // Write via a temp file + rename so a crash mid-write cannot
    // leave a truncated cert/key that then hard-fails every start.
    let tmp = path.with_extension("pem.tmp");
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| format!("tls: cannot write {}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("tls: cannot write {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("tls: cannot sync {}: {e}", tmp.display()))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("tls: cannot install {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_data() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nodeva-tls-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cert_generated_once_and_fingerprint_stable() {
        let data = temp_data();
        let first = setup(&data, 8443).unwrap();
        assert_eq!(first.runtime.fingerprint_sha256.len(), 64);
        assert!(first
            .runtime
            .fingerprint_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(data.join("tls/cert.pem").is_file());
        assert!(data.join("tls/key.pem").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(data.join("tls")).unwrap().permissions().mode() & 0o777;
            let key_mode = std::fs::metadata(data.join("tls/key.pem")).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "tls dir private");
            assert_eq!(key_mode, 0o600, "private key private");
        }
        // Second setup reuses the stored pair: same fingerprint.
        let second = setup(&data, 8443).unwrap();
        assert_eq!(first.runtime.fingerprint_sha256, second.runtime.fingerprint_sha256);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn corrupt_or_incomplete_pair_is_hard_error() {
        let data = temp_data();
        std::fs::create_dir_all(data.join("tls")).unwrap();
        std::fs::write(data.join("tls/cert.pem"), b"not a pem").unwrap();
        // Incomplete pair (no key) must not silently regenerate.
        assert!(setup(&data, 8443).is_err());
        std::fs::write(data.join("tls/key.pem"), b"also not a pem").unwrap();
        assert!(setup(&data, 8443).is_err(), "corrupt pair hard-fails");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn current_year_sane() {
        assert!((2024..=2100).contains(&current_year()));
    }
}
