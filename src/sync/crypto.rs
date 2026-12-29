//! The C# version's file format: "STB2" | salt | IV | revision | AES-256-CBC | HMAC-SHA256.
//! The MAC covers everything before it and "|name", so files cannot be swapped.

use std::collections::HashMap;

use aes::Aes256;
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

const MAGIC: &[u8; 4] = b"STB2";
const MAGIC_V1: &[u8; 4] = b"STB1";
const SALT: usize = 16;
const IV: usize = 16;
const REVISION: usize = 8;
const MAC: usize = 32;
const ITERATIONS: u32 = 120_000;

pub const DAMAGED: &str =
    "云端文件不是本程序加密的，或已损坏（其他电脑的程序版本太旧也会这样，请都更新到最新版）";
pub const WRONG: &str = "同步密码不对，和其他电脑上设置的不一样，或者云端文件被替换过";

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .expect("Windows random generator");
    bytes
}

#[derive(Debug)]
pub struct Opened {
    pub data: Vec<u8>,
    pub revision: i64,
    pub legacy: bool,
}

/// One session: a single salt for uploads, keys derived once per salt.
pub struct Crypto {
    passphrase: String,
    salt: [u8; SALT],
    keys: HashMap<[u8; SALT], [u8; 64]>,
}

impl Crypto {
    pub fn new(passphrase: &str) -> Self {
        Self {
            passphrase: passphrase.into(),
            salt: random(),
            keys: HashMap::new(),
        }
    }

    fn keys(&mut self, salt: [u8; SALT]) -> [u8; 64] {
        let passphrase = &self.passphrase;
        *self.keys.entry(salt).or_insert_with(|| {
            let mut key = [0; 64];
            pbkdf2::pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), &salt, ITERATIONS, &mut key);
            key
        })
    }

    pub fn encrypt(&mut self, data: &[u8], name: &str, revision: i64) -> Vec<u8> {
        let keys = self.keys(self.salt);
        let iv: [u8; IV] = random();
        let mut body = vec![0; data.len() + 16];
        body[..data.len()].copy_from_slice(data);
        let len = cbc::Encryptor::<Aes256>::new_from_slices(&keys[..32], &iv)
            .expect("key and IV sizes")
            .encrypt_padded::<Pkcs7>(&mut body, data.len())
            .expect("room for padding")
            .len();
        let mut out = Vec::from(MAGIC);
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&iv);
        out.extend_from_slice(&revision.to_le_bytes());
        out.extend_from_slice(&body[..len]);
        let tag = mac(&keys[32..], &out, Some(name)).finalize().into_bytes();
        out.extend_from_slice(&tag);
        out
    }

    pub fn decrypt(&mut self, blob: &[u8], name: &str) -> Result<Opened, &'static str> {
        let legacy = blob.starts_with(MAGIC_V1);
        if !legacy && !blob.starts_with(MAGIC) {
            return Err(DAMAGED);
        }
        let header = 4 + SALT + IV + if legacy { 0 } else { REVISION };
        if blob.len() < header + 16 + MAC {
            return Err(DAMAGED);
        }
        let salt: [u8; SALT] = blob[4..4 + SALT].try_into().expect("salt size");
        let keys = self.keys(salt);
        let (signed, tag) = blob.split_at(blob.len() - MAC);
        mac(&keys[32..], signed, (!legacy).then_some(name))
            .verify_slice(tag)
            .map_err(|_| WRONG)?;
        let iv = &blob[4 + SALT..4 + SALT + IV];
        let revision = if legacy {
            0
        } else {
            i64::from_le_bytes(blob[header - REVISION..header].try_into().expect("8 bytes"))
        };
        let mut body = signed[header..].to_vec();
        let len = cbc::Decryptor::<Aes256>::new_from_slices(&keys[..32], iv)
            .expect("key and IV sizes")
            .decrypt_padded::<Pkcs7>(&mut body)
            .map_err(|_| DAMAGED)?
            .len();
        body.truncate(len);
        Ok(Opened {
            data: body,
            revision,
            legacy,
        })
    }
}

fn mac(key: &[u8], data: &[u8], name: Option<&str>) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    mac.update(data);
    if let Some(name) = name {
        mac.update(b"|");
        mac.update(name.as_bytes());
    }
    mac
}

#[cfg(test)]
mod tests {
    use base64::{Engine, engine::general_purpose::STANDARD};

    /// Made by the C# version's SyncCrypto: password "测试 password", name "notes.bin".
    const FROM_CSHARP: &str = "U1RCMutaMrAEY65k8lqqnH3G0EqAkyamctYOVKNKflrpNQ7tBwAAAAAAAABnuBIX8NGE3ezZYuR2ftFnwBH08d97S78YEzdqI3GQzRZugkaaKBKjucwyag1YYmyEjM4aLbJ1nUY31XxfgB9D";

    #[test]
    fn opens_files_of_the_csharp_version() {
        let mut crypto = super::Crypto::new("测试 password");
        let blob = STANDARD.decode(FROM_CSHARP).unwrap();
        let opened = crypto.decrypt(&blob, "notes.bin").unwrap();
        assert_eq!(opened.data, "来自旧版 hello".as_bytes());
        assert_eq!((opened.revision, opened.legacy), (7, false));
        assert_eq!(
            crypto.decrypt(&blob, "clipboard.bin").unwrap_err(),
            super::WRONG
        );
    }

    #[test]
    fn round_trips_and_rejects_changes() {
        let mut crypto = super::Crypto::new("测试 password");
        let mut blob = crypto.encrypt("from rust".as_bytes(), "notes.bin", 9);
        println!("RUST_BLOB={}", STANDARD.encode(&blob));
        let opened = crypto.decrypt(&blob, "notes.bin").unwrap();
        assert_eq!(
            (opened.data.as_slice(), opened.revision),
            (&b"from rust"[..], 9)
        );
        blob[40] ^= 1;
        assert!(crypto.decrypt(&blob, "notes.bin").is_err());
        assert_eq!(crypto.decrypt(b"junk", "x").unwrap_err(), super::DAMAGED);
    }
}
