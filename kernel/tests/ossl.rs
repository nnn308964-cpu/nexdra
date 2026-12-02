//! Encryption and signatures through the system OpenSSL 3 tool (vetted primitives; nothing implemented here).
use nexdra_kernel::ossl::{self, Sealer};
use std::path::PathBuf;

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn tmp(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nexdra-ossl-{}-{}-{}", tag, std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn signatures_verify_only_for_the_exact_bytes_and_the_right_key() {
    let d = tmp("sig");
    let bin = ossl::binary();
    let (k1, p1, k2, p2) = (d.join("a.key"), d.join("a.pub"), d.join("b.key"), d.join("b.pub"));
    ossl::ed25519_keygen(&bin, &k1, &p1).unwrap();
    ossl::ed25519_keygen(&bin, &k2, &p2).unwrap();
    assert!(ossl::ed25519_keygen(&bin, &k1, &p1).is_err(), "never overwrites an existing key");
    let sig = ossl::ed25519_sign(&bin, &k1, b"index bytes", &d.join("t")).unwrap();
    assert_eq!(sig.len(), 64);
    assert!(ossl::ed25519_verify(&bin, &p1, b"index bytes", &sig, &d.join("t")).unwrap());
    assert!(!ossl::ed25519_verify(&bin, &p1, b"index bytez", &sig, &d.join("t")).unwrap(), "one changed byte");
    assert!(!ossl::ed25519_verify(&bin, &p2, b"index bytes", &sig, &d.join("t")).unwrap(), "another key");
    assert!(!ossl::ed25519_verify(&bin, &p1, b"index bytes", &sig[..63], &d.join("t")).unwrap(), "short signature");
    let mut bad = sig.clone();
    bad[10] ^= 1;
    assert!(!ossl::ed25519_verify(&bin, &p1, b"index bytes", &bad, &d.join("t")).unwrap());
    // a missing public key file is an ERROR, never "valid"
    assert!(ossl::ed25519_verify(&bin, &d.join("none.pub"), b"index bytes", &sig, &d.join("t")).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&k1).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(std::fs::read_dir(d.join("t")).unwrap().next().is_none(), "scratch files are removed");
}

#[test]
fn sealed_data_is_encrypted_authenticated_and_tamper_evident() {
    let d = tmp("seal");
    let s = Sealer::open(&d.join("keys")).unwrap();
    let secret = b"{\"question\":\"the file said: hunter2-PLAINTEXT-MARKER\"}";
    let sealed = s.seal(secret).unwrap();
    assert!(!sealed.windows(9).any(|w| w == b"PLAINTEXT"), "the plaintext does not appear in the stored bytes");
    assert_eq!(s.unseal(&sealed).unwrap(), secret);
    assert_ne!(s.seal(secret).unwrap(), sealed, "salted: sealing twice gives different bytes");
    for i in [0usize, 70, sealed.len() - 1] {
        let mut t = sealed.clone();
        t[i] ^= 0x40;
        assert!(s.unseal(&t).is_err(), "a flipped byte at {} is detected", i);
    }
    assert!(s.unseal(&sealed[..sealed.len() - 5]).is_err(), "truncation is detected");
    assert!(s.unseal(b"plain old json").is_err());
    // another installation's keys cannot open it
    let other = Sealer::open(&d.join("other-keys")).unwrap();
    assert!(other.unseal(&sealed).is_err());
    // the same key directory reopened later still works (keys persist, are not regenerated)
    let again = Sealer::open(&d.join("keys")).unwrap();
    assert_eq!(again.unseal(&sealed).unwrap(), secret);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(d.join("keys")).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(d.join("keys/seal.pass")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(d.join("keys/seal-sign.pem")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn a_missing_or_wrong_openssl_fails_closed() {
    let d = tmp("missing");
    assert!(Sealer::open_with("/nonexistent/openssl", &d.join("k")).unwrap_err().contains("cannot run"));
    assert!(ossl::ed25519_keygen("/nonexistent/openssl", &d.join("a"), &d.join("b")).is_err());
    // a program that is not OpenSSL 3 is refused too
    assert!(ossl::check("true").is_err());
}
