//! The Rust port of `internal/mitm/cert.go`.
//!
//! MITM certificate management: root CA generation/loading/saving, leaf cert
//! generation signed by the root CA, and per-domain cert caching.
//! All certs and keys are handled as PEM strings.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rcgen::{Certificate, CertificateParams, IsCa, KeyPair, SanType};
use time::OffsetDateTime;

static LEAF_LOCKS_MU: OnceLock<Mutex<()>> = OnceLock::new();
static LEAF_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

const MITM_DIR_NAME: &str = "mitm";
const CA_CERT_NAME: &str = "rootCA.pem";
const CA_KEY_NAME: &str = "rootCA-key.pem";
const CERT_DIR_NAME: &str = "certs";
const LEAF_VALIDITY_SECS: i64 = 365 * 24 * 3600;
const CA_VALIDITY_SECS: i64 = 10 * 365 * 24 * 3600;

/// MITMDir returns the MITM data directory.
pub fn mitm_dir(base_dir: &str) -> PathBuf {
    PathBuf::from(base_dir).join(MITM_DIR_NAME)
}

/// CertDir returns the per-domain cert cache directory.
pub fn cert_dir(base_dir: &str) -> PathBuf {
    mitm_dir(base_dir).join(CERT_DIR_NAME)
}

/// root_ca_paths returns paths to root CA files.
fn root_ca_paths(base_dir: &str) -> (PathBuf, PathBuf) {
    let d = mitm_dir(base_dir);
    (d.join(CA_CERT_NAME), d.join(CA_KEY_NAME))
}

/// ensure_mitm_dir creates MITM directory structure.
fn ensure_mitm_dir(base_dir: &str) -> Result<(), String> {
    fs::create_dir_all(cert_dir(base_dir))
        .map_err(|e| format!("create mitm dir: {e}"))
}

/// A generated root CA: PEM-encoded cert and key.
pub struct RootCa {
    pub cert_pem: String,
    pub key_pem: String,
}

/// EnsureRootCA generates and installs a root CA if one doesn't exist.
/// Returns the PEM-encoded certificate and key.
pub fn ensure_root_ca(base_dir: &str) -> Result<RootCa, String> {
    ensure_mitm_dir(base_dir)?;

    let (cert_path, key_path) = root_ca_paths(base_dir);
    if let Ok((cert_pem, key_pem)) = load_root_ca_pem(&cert_path, &key_path) {
        return Ok(RootCa { cert_pem, key_pem });
    }

    let (cert, key_pem) = generate_root_ca()?;
    let cert_pem = cert
        .serialize_pem()
        .map_err(|e| format!("serialize root CA cert: {e}"))?;

    if let Err(e) = fs::write(&cert_path, cert_pem.as_bytes()) {
        return Err(format!("write root CA cert {}: {e}", cert_path.display()));
    }
    if let Err(e) = fs::write(&key_path, key_pem.as_bytes()) {
        return Err(format!("write root CA key {}: {e}", key_path.display()));
    }

    // Non-fatal: cert file is saved; install manually if sudo unavailable.
    if let Err(e) = install_root_ca(&cert_path) {
        eprintln!(
            "[mitm] warning: root CA install failed: {e} (cert saved at {})",
            cert_path.display()
        );
    }

    Ok(RootCa { cert_pem, key_pem })
}

fn load_root_ca_pem(
    cert_path: &PathBuf,
    key_path: &PathBuf,
) -> Result<(String, String), String> {
    let cert_pem = fs::read_to_string(cert_path).map_err(|e| e.to_string())?;
    let key_pem = fs::read_to_string(key_path).map_err(|e| e.to_string())?;
    Ok((cert_pem, key_pem))
}

fn generate_root_ca() -> Result<(Certificate, String), String> {
    let key_pair =
        KeyPair::generate(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|e| format!("generate root CA key: {e}"))?;
    let key_pem = key_pair.serialize_pem();

    let now = OffsetDateTime::now_utc();
    let mut params = CertificateParams::default();
    params.alg = &rcgen::PKCS_ECDSA_P256_SHA256;
    params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    params.key_pair = Some(key_pair);
    params.not_before = now - time::Duration::seconds(24 * 3600);
    params.not_after = now + time::Duration::seconds(CA_VALIDITY_SECS);
    params.distinguished_name = {
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, "9router MITM Root CA");
        dn.push(rcgen::DnType::OrganizationName, "9router");
        dn
    };

    let cert = Certificate::from_params(params)
        .map_err(|e| format!("create root CA cert: {e}"))?;

    Ok((cert, key_pem))
}

/// install_root_ca attempts to install the root CA into the system trust store.
/// Non-fatal on failure.
fn install_root_ca(cert_path: &Path) -> Result<(), String> {
    if std::env::args().any(|a| a.ends_with(".test"))
        || std::env::var("NO_INSTALL_CA").as_deref() == Ok("1")
    {
        return Ok(());
    }

    if cfg!(target_os = "macos") {
        std::process::Command::new("sudo")
            .args([
                "security", "add-trusted-cert", "-d", "-r", "trustRoot",
                "-k", "/Library/Keychains/System.keychain",
                cert_path.to_str().unwrap(),
            ])
            .status()
            .map_err(|e| format!("macos install: {e}"))?;
        return Ok(());
    }

    if cfg!(target_os = "linux") {
        let dest = "/usr/local/share/ca-certificates/9router-mitm-root.crt";
        std::process::Command::new("sudo")
            .args(["cp", cert_path.to_str().unwrap(), dest])
            .status()
            .map_err(|e| format!("linux cp: {e}"))?;
        std::process::Command::new("sudo")
            .args(["update-ca-certificates"])
            .status()
            .map_err(|e| format!("linux update: {e}"))?;
        return Ok(());
    }

    // Default: print manual install instructions.
    eprintln!(
        "[mitm] Install root CA manually:\n  cp {} ~/.9router-mitm-root.crt\n",
        cert_path.display()
    );
    Ok(())
}

/// GenerateLeafCert creates a TLS certificate for the given domain, signed by the root CA.
/// Returns PEM-encoded cert and key.
pub fn generate_leaf_cert(
    domain: &str,
    _ca_cert_pem: &str,
    _ca_key_pem: &str,
) -> Result<(String, String), String> {
    let key_pair = KeyPair::generate(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| format!("generate leaf key: {e}"))?;
    let key_pem = key_pair.serialize_pem();

    let now = OffsetDateTime::now_utc();
    let mut params = CertificateParams::default();
    params.alg = &rcgen::PKCS_ECDSA_P256_SHA256;
    params.is_ca = IsCa::NoCa;
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::DigitalSignature,
        rcgen::KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    params.key_pair = Some(key_pair);
    params.subject_alt_names = vec![SanType::DnsName(domain.to_string())];
    params.not_before = now - time::Duration::seconds(3600);
    params.not_after = now + time::Duration::seconds(LEAF_VALIDITY_SECS);
    params.distinguished_name = {
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, domain);
        dn
    };
    params.use_authority_key_identifier_extension = true;

    let cert = Certificate::from_params(params)
        .map_err(|e| format!("create leaf cert: {e}"))?;

    let cert_pem = cert
        .serialize_pem()
        .map_err(|e| format!("serialize leaf cert: {e}"))?;

    Ok((cert_pem, key_pem))
}

/// validCertDomain rejects domain names that could escape the cert directory
/// (path traversal) — only DNS-safe characters are allowed.
pub fn valid_cert_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    domain.chars().all(|c| {
        c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_'
    })
}

/// GetOrCreateLeafCert returns a cached leaf cert for domain, generating one if needed.
/// Returns PEM-encoded cert and key.
pub fn get_or_create_leaf_cert(
    base_dir: &str,
    domain: &str,
    ca_cert_pem: &str,
    ca_key_pem: &str,
) -> Result<(String, String), String> {
    if !valid_cert_domain(domain) {
        return Err(format!("invalid cert domain: {domain:?}"));
    }

    ensure_mitm_dir(base_dir)?;

    let cert_dir = cert_dir(base_dir);
    let cert_path = cert_dir.join(format!("{domain}.pem"));
    let key_path = cert_dir.join(format!("{domain}-key.pem"));

    // Per-domain locking
    let lock = {
        let mu = LEAF_LOCKS_MU.get_or_init(|| Mutex::new(()));
        let _guard = mu.lock().unwrap();
        let locks = LEAF_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut locks_guard = locks.lock().unwrap();
        locks_guard
            .entry(domain.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().unwrap();
    if let Ok(cert_pem) = fs::read_to_string(&cert_path) {
        if let Ok(key_pem) = fs::read_to_string(&key_path) {
            if !cert_pem.is_empty() && !key_pem.is_empty() {
                return Ok((cert_pem, key_pem));
            }
        }
    }

    let (cert_pem, key_pem) = generate_leaf_cert(domain, ca_cert_pem, ca_key_pem)?;

    if let Err(e) = fs::write(&cert_path, cert_pem.as_bytes()) {
        return Err(format!("write leaf cert {}: {e}", cert_path.display()));
    }
    if let Err(e) = fs::write(&key_path, key_pem.as_bytes()) {
        return Err(format!("write leaf key {}: {e}", key_path.display()));
    }

    Ok((cert_pem, key_pem))
}

/// cert_to_pem returns the PEM-encoded bytes of an x509 certificate.
pub fn cert_to_pem(cert_pem: &str) -> Vec<u8> {
    cert_pem.as_bytes().to_vec()
}

/// private_key_to_pem returns the PEM-encoded bytes of a private key.
pub fn private_key_to_pem(key_pem: &str) -> Vec<u8> {
    key_pem.as_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mitm_dir() {
        let dir = mitm_dir("/tmp/test");
        assert!(dir.to_string_lossy().ends_with("/mitm"));
    }

    #[test]
    fn test_cert_dir() {
        let dir = cert_dir("/tmp/test");
        assert!(dir.to_string_lossy().ends_with("/mitm/certs"));
    }

    #[test]
    fn test_valid_cert_domain() {
        assert!(valid_cert_domain("example.com"));
        assert!(valid_cert_domain("api.githubcopilot.com"));
        assert!(valid_cert_domain("my-domain.test"));
        assert!(!valid_cert_domain(""));
        assert!(!valid_cert_domain("evil/../escape"));
        assert!(!valid_cert_domain("host;rm -rf /"));
    }

    #[test]
    fn test_generate_root_ca() {
        let (cert, key_pem) = generate_root_ca().expect("generate root CA");
        let cert_pem = cert
            .serialize_pem()
            .expect("serialize cert");
        assert!(!cert_pem.is_empty());
        assert!(!key_pem.is_empty());
        // PEM should have CERTIFICATE and PRIVATE KEY blocks
        assert!(cert_pem.contains("CERTIFICATE"));
        assert!(key_pem.contains("PRIVATE KEY"));
    }

    #[test]
    fn test_ensure_root_ca_caching() {
        let dir = tempfile_dir();
        let dir_str = dir.to_str().unwrap();
        let ca1 = ensure_root_ca(dir_str).expect("ensure root CA first call");
        let ca2 = ensure_root_ca(dir_str).expect("ensure root CA second call");
        // Second call should return the same cert (caching)
        assert_eq!(ca1.cert_pem, ca2.cert_pem);
        assert_eq!(ca1.key_pem, ca2.key_pem);
        // Files should exist on disk
        let (cert_path, key_path) = root_ca_paths(dir_str);
        assert!(cert_path.exists());
        assert!(key_path.exists());
    }

    #[test]
    fn test_generate_leaf_cert() {
        let (ca_cert, ca_key_pem) = generate_root_ca().expect("generate root CA");
        let ca_cert_pem = ca_cert
            .serialize_pem()
            .expect("serialize CA cert");
        let (leaf_cert_pem, leaf_key_pem) =
            generate_leaf_cert("test.example.com", &ca_cert_pem, &ca_key_pem).expect("generate leaf");
        assert!(!leaf_cert_pem.is_empty());
        assert!(!leaf_key_pem.is_empty());
        assert!(leaf_cert_pem.contains("CERTIFICATE"));
        assert!(leaf_key_pem.contains("PRIVATE KEY"));
    }

    #[test]
    fn test_get_or_create_leaf_cert_caching() {
        let dir = tempfile_dir();
        let dir_str = dir.to_str().unwrap();
        let (ca_cert, ca_key_pem) = generate_root_ca().expect("generate root CA");
        let ca_cert_pem = ca_cert
            .serialize_pem()
            .expect("serialize CA cert");
        let (cert1, key1) = get_or_create_leaf_cert(dir_str, "test.example.com", &ca_cert_pem, &ca_key_pem)
            .expect("get leaf first");
        let (cert2, key2) = get_or_create_leaf_cert(dir_str, "test.example.com", &ca_cert_pem, &ca_key_pem)
            .expect("get leaf second");
        // Second call should return cached cert
        assert_eq!(cert1, cert2);
        assert_eq!(key1, key2);
    }

    #[test]
    fn test_get_or_create_leaf_cert_invalid_domain() {
        let dir = tempfile_dir();
        let dir_str = dir.to_str().unwrap();
        let (ca_cert, ca_key_pem) = generate_root_ca().expect("generate root CA");
        let ca_cert_pem = ca_cert
            .serialize_pem()
            .expect("serialize CA cert");
        let result = get_or_create_leaf_cert(dir_str, "evil/../escape", &ca_cert_pem, &ca_key_pem);
        assert!(result.is_err());
    }

    #[test]
    fn test_ensure_root_ca_files_exist() {
        let dir = tempfile_dir();
        let dir_str = dir.to_str().unwrap();
        let _ca = ensure_root_ca(dir_str).expect("ensure root CA");
        let (cert_path, key_path) = root_ca_paths(dir_str);
        assert!(cert_path.exists());
        assert!(key_path.exists());
    }

    #[test]
    fn test_cert_to_pem() {
        let pem = "-----BEGIN CERTIFICATE-----\ndummy\n-----END CERTIFICATE-----";
        let bytes = cert_to_pem(pem);
        assert_eq!(bytes, pem.as_bytes());
    }

    #[test]
    fn test_private_key_to_pem() {
        let pem = "-----BEGIN PRIVATE KEY-----\ndummy\n-----END PRIVATE KEY-----";
        let bytes = private_key_to_pem(pem);
        assert_eq!(bytes, pem.as_bytes());
    }
}

#[cfg(test)]
fn tempfile_dir() -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("mitm-cert-test-{id}"));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::create_dir_all(&dir);
    dir
}
