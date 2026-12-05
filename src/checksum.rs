//! File integrity verification (MD5, SHA-1, SHA-256, SHA-512).

use std::io::Read;
use std::path::Path;
use std::str::FromStr;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::Digest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HashAlgo {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl HashAlgo {
    pub fn name(self) -> &'static str {
        match self {
            HashAlgo::Md5 => "md5",
            HashAlgo::Sha1 => "sha1",
            HashAlgo::Sha256 => "sha256",
            HashAlgo::Sha512 => "sha512",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checksum {
    pub algo: HashAlgo,
    pub hex: String,
}

impl std::fmt::Display for Checksum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.algo.name(), self.hex)
    }
}

impl FromStr for Checksum {
    type Err = anyhow::Error;

    /// Accepts `sha256:<hex>` or a bare hex digest (algorithm inferred from its length).
    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        let (algo_name, hex) = match s.split_once(':') {
            Some((a, h)) => (Some(a.trim().to_ascii_lowercase()), h.trim()),
            None => (None, s),
        };
        let hex = hex.to_ascii_lowercase();
        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(anyhow!("checksum must be a hexadecimal digest"));
        }
        let algo = match algo_name.as_deref() {
            Some("md5") => HashAlgo::Md5,
            Some("sha1") | Some("sha-1") => HashAlgo::Sha1,
            Some("sha256") | Some("sha-256") => HashAlgo::Sha256,
            Some("sha512") | Some("sha-512") => HashAlgo::Sha512,
            Some(other) => return Err(anyhow!("unknown hash algorithm '{other}'")),
            None => match hex.len() {
                32 => HashAlgo::Md5,
                40 => HashAlgo::Sha1,
                64 => HashAlgo::Sha256,
                128 => HashAlgo::Sha512,
                n => return Err(anyhow!("cannot infer the algorithm from a {n}-character digest")),
            },
        };
        Ok(Checksum { algo, hex })
    }
}

fn digest_reader<D: Digest>(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = D::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Computes the hex digest of a file. Blocking: call from `spawn_blocking`.
pub fn hash_file(path: &Path, algo: HashAlgo) -> Result<String> {
    match algo {
        HashAlgo::Md5 => digest_reader::<md5::Md5>(path),
        HashAlgo::Sha1 => digest_reader::<sha1::Sha1>(path),
        HashAlgo::Sha256 => digest_reader::<sha2::Sha256>(path),
        HashAlgo::Sha512 => digest_reader::<sha2::Sha512>(path),
    }
}

/// Verifies a file against an expected checksum. Blocking.
pub fn verify_file(path: &Path, expected: &Checksum) -> Result<bool> {
    Ok(hash_file(path, expected.algo)? == expected.hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_checksums() {
        let c: Checksum = "sha256:ABCDEF0123".parse().unwrap();
        assert_eq!(c.algo, HashAlgo::Sha256);
        assert_eq!(c.hex, "abcdef0123");
        let md5: Checksum = "d41d8cd98f00b204e9800998ecf8427e".parse().unwrap();
        assert_eq!(md5.algo, HashAlgo::Md5);
        assert!("zzz".parse::<Checksum>().is_err());
    }
}
