//! Encryption and digital signatures through the system **OpenSSL 3.x command-line tool**.
//!
//! Why not in-process: the approved specification forbids implementing cryptography ourselves, and the project has no
//! third-party Rust dependencies. So the primitives (Ed25519, AES-256-CBC with PBKDF2) are OpenSSL's; this module only
//! runs `openssl`, feeds it data on standard input and reads standard output. Secrets are never put on the command line:
//! passphrases and private keys are passed as FILES (mode 0600), plaintext goes through a pipe and is never written to disk.
//! If `openssl` is missing or older than 3.0 every function returns an error and callers must FAIL CLOSED (not fall
//! back to plaintext or to "no signature").
//!
//! Environment: `NEXDRA_OPENSSL` names the binary to run (default `openssl`).
//! The random bytes for new keys come from the operating system (`/dev/urandom`) or from `openssl rand`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn binary() -> String {
    std::env::var("NEXDRA_OPENSSL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "openssl".into())
}

fn run(bin: &str, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run '{}': {} (install OpenSSL 3, for example `pkg install openssl-tool` on Termux)", bin, e))?;
    if let Some(data) = stdin {
        let mut si = child.stdin.take().ok_or("no stdin")?;
        let data = data.to_vec();
        // Write from a thread so a large input cannot deadlock against a full output pipe.
        let h = std::thread::spawn(move || {
            let _ = si.write_all(&data);
        });
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        let _ = h.join();
        return finish(out);
    }
    finish(child.wait_with_output().map_err(|e| e.to_string())?)
}

fn finish(out: std::process::Output) -> Result<Vec<u8>, String> {
    if out.status.success() {
        Ok(out.stdout)
    } else {
        // stderr of openssl does not contain our secrets (they are only ever in files), but keep it short anyway.
        Err(String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("openssl failed").chars().take(200).collect())
    }
}

/// OpenSSL 3.x present? Returns its version line.
pub fn check(bin: &str) -> Result<String, String> {
    let v = String::from_utf8_lossy(&run(bin, &["version"], None)?).trim().to_string();
    let major = v.split_whitespace().nth(1).and_then(|n| n.split('.').next()).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
    // LibreSSL and OpenSSL 1.x lack `pkeyutl -rawin` (needed for Ed25519): refuse them rather than fail later.
    if !v.starts_with("OpenSSL") || major < 3 {
        return Err(format!("OpenSSL 3.x is required (found: {})", v));
    }
    Ok(v)
}

fn private_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    crate::platform::owner_only_file(&mut o);
    let mut f = o.open(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| e.to_string())
}

pub fn private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    crate::platform::owner_only_dir(dir).map_err(|e| e.to_string())
}

pub fn random_hex(n_bytes: usize) -> Result<String, String> {
    use std::io::Read;
    let mut buf = vec![0u8; n_bytes];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).map_err(|e| format!("no operating-system random source: {}", e))?;
    Ok(buf.iter().map(|b| format!("{:02x}", b)).collect())
}

/// Creates an Ed25519 key pair: private key (mode 0600, never overwritten) and public key (PEM).
pub fn ed25519_keygen(bin: &str, private_pem: &Path, public_pem: &Path) -> Result<(), String> {
    check(bin)?;
    if private_pem.exists() || public_pem.exists() {
        return Err("a key already exists at that path; refusing to overwrite it".into());
    }
    let key = run(bin, &["genpkey", "-algorithm", "ed25519"], None)?;
    private_write(private_pem, &key)?;
    let publ = run(bin, &["pkey", "-pubout", "-inform", "PEM"], Some(&key))?;
    std::fs::write(public_pem, publ).map_err(|e| e.to_string())
}

fn with_temp<T>(dir: &Path, data: &[u8], f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    private_dir(dir)?;
    let p: PathBuf = dir.join(format!("tmp-{}-{}", std::process::id(), random_hex(6)?));
    private_write(&p, data)?;
    let r = f(&p);
    let _ = std::fs::remove_file(&p);
    r
}

/// Signs `data` (raw Ed25519 over the exact bytes). `tmp` is a private scratch directory (only `data` is written there).
pub fn ed25519_sign(bin: &str, private_pem: &Path, data: &[u8], tmp: &Path) -> Result<Vec<u8>, String> {
    with_temp(tmp, data, |f| run(bin, &["pkeyutl", "-sign", "-rawin", "-inkey", &private_pem.to_string_lossy(), "-in", &f.to_string_lossy()], None))
}

/// True only for a valid signature. Any error (missing tool, bad key file) is an `Err`, never `Ok(true)`.
pub fn ed25519_verify(bin: &str, public_pem: &Path, data: &[u8], sig: &[u8], tmp: &Path) -> Result<bool, String> {
    if sig.len() != 64 {
        return Ok(false);
    }
    with_temp(tmp, sig, |sf| {
        with_temp(tmp, data, |df| {
            let out = Command::new(bin)
                .args(["pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", &public_pem.to_string_lossy(), "-in", &df.to_string_lossy(), "-sigfile", &sf.to_string_lossy()])
                .output()
                .map_err(|e| format!("cannot run '{}': {}", bin, e))?;
            if out.status.success() {
                return Ok(true);
            }
            let msg = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
            if msg.contains("Signature Verification Failure") {
                Ok(false)
            } else {
                Err(msg.lines().next().unwrap_or("verification could not run").chars().take(200).collect())
            }
        })
    })
}

const ITER: &str = "10000";

pub fn aes_encrypt(bin: &str, pass_file: &Path, plain: &[u8]) -> Result<Vec<u8>, String> {
    run(bin, &["enc", "-aes-256-cbc", "-pbkdf2", "-iter", ITER, "-salt", "-pass", &format!("file:{}", pass_file.display())], Some(plain))
}

pub fn aes_decrypt(bin: &str, pass_file: &Path, cipher: &[u8]) -> Result<Vec<u8>, String> {
    run(bin, &["enc", "-d", "-aes-256-cbc", "-pbkdf2", "-iter", ITER, "-pass", &format!("file:{}", pass_file.display())], Some(cipher))
}

/// Authenticated encryption at rest: AES-256-CBC (random 256-bit passphrase file) with an Ed25519 signature over
/// `magic || ciphertext` (encrypt-then-sign). Any change to the stored bytes is detected before decryption.
/// Keys live in `dir` (mode 0700) next to the data's owner: this protects the stored files if THEY are copied, backed up
/// or read without the key directory, and detects tampering. It does not protect against someone who can read the key
/// directory as the same user.
#[derive(Debug)]
pub struct Sealer {
    bin: String,
    pass: PathBuf,
    sign: PathBuf,
    public: PathBuf,
    tmp: PathBuf,
}

const MAGIC: &[u8] = b"NXSEAL1\n";

impl Sealer {
    pub fn open(dir: &Path) -> Result<Sealer, String> {
        Sealer::open_with(&binary(), dir)
    }

    pub fn open_with(bin: &str, dir: &Path) -> Result<Sealer, String> {
        check(bin)?;
        private_dir(dir)?;
        let (pass, sign, public) = (dir.join("seal.pass"), dir.join("seal-sign.pem"), dir.join("seal-sign.pub.pem"));
        if !pass.exists() {
            private_write(&pass, random_hex(32)?.as_bytes()).or_else(|e| if pass.exists() { Ok(()) } else { Err(e) })?;
        }
        if !sign.exists() {
            ed25519_keygen(bin, &sign, &public).or_else(|e| if sign.exists() && public.exists() { Ok(()) } else { Err(e) })?;
        }
        Ok(Sealer { bin: bin.into(), pass, sign, public, tmp: dir.join("tmp") })
    }

    pub fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, String> {
        let ct = aes_encrypt(&self.bin, &self.pass, plain)?;
        let mut body = MAGIC.to_vec();
        body.extend_from_slice(&ct);
        let sig = ed25519_sign(&self.bin, &self.sign, &body, &self.tmp)?;
        if sig.len() != 64 {
            return Err("unexpected signature length".into());
        }
        let mut out = sig;
        out.extend_from_slice(&body);
        Ok(out)
    }

    pub fn unseal(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        if data.len() < 64 + MAGIC.len() || &data[64..64 + MAGIC.len()] != MAGIC {
            return Err("not a sealed file".into());
        }
        let (sig, body) = data.split_at(64);
        if !ed25519_verify(&self.bin, &self.public, body, sig, &self.tmp)? {
            return Err("the stored file was changed or does not belong to this installation (signature check failed)".into());
        }
        aes_decrypt(&self.bin, &self.pass, &body[MAGIC.len()..])
    }
}
