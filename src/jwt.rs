//! HS* / RS* signing and verification of JWTs.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Local, Utc};
use ring::{hmac, signature};
use serde_json::{Value, json};
use x509_parser::prelude::{FromDer, SubjectPublicKeyInfo, X509Certificate};

const COMMON_SECRETS: [&str; 12] = [
    "secret",
    "password",
    "123456",
    "12345678",
    "changeme",
    "your-256-bit-secret",
    "your-384-bit-secret",
    "your-512-bit-secret",
    "key",
    "jwt",
    "test",
    "admin",
];

pub struct Decoded {
    pub header: Value,
    pub payload: Value,
    pub signed: bool,
    pub alg: String,
}

fn from_base64url(part: &str) -> Result<Vec<u8>, String> {
    let text = part.replace('+', "-").replace('/', "_");
    URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .map_err(|_| "不是有效的 Base64".into())
}

fn part(text: &str) -> Result<Value, String> {
    serde_json::from_slice(&from_base64url(text)?).map_err(|e| e.to_string())
}

pub fn decode(token: &str) -> Result<Decoded, String> {
    let parts: Vec<&str> = token.split('.').collect();
    if !matches!(parts.len(), 2 | 3) {
        return Err("JWT 应由 2 个点分成 3 段".into());
    }
    let header = part(parts[0])?;
    let alg = header["alg"].as_str().unwrap_or_default().to_string();
    Ok(Decoded {
        payload: part(parts[1])?,
        signed: parts.len() == 3 && !parts[2].is_empty(),
        header,
        alg,
    })
}

fn time(payload: &Value, claim: &str) -> Option<DateTime<Local>> {
    let seconds = payload.get(claim)?.as_f64()? as i64;
    DateTime::<Utc>::from_timestamp(seconds, 0).map(|t| t.with_timezone(&Local))
}

pub fn expired(payload: &Value) -> bool {
    time(payload, "exp").is_some_and(|exp| exp < Local::now())
}

pub fn describe(payload: &Value, signed: bool) -> String {
    let format = |t: DateTime<Local>| t.format("%Y-%m-%d %H:%M:%S").to_string();
    let mut parts = Vec::new();
    if let Some(t) = time(payload, "iat") {
        parts.push(format!("签发 {}", format(t)));
    }
    if let Some(t) = time(payload, "nbf") {
        parts.push(format!("生效 {}", format(t)));
    }
    if let Some(exp) = time(payload, "exp") {
        let left = exp.signed_duration_since(Local::now());
        let note = if left.num_milliseconds() < 0 {
            "（已过期）".into()
        } else if left.num_days() >= 1 {
            format!("（剩余 {} 天）", left.num_days())
        } else {
            let s = left.num_seconds();
            format!("（剩余 {:02}:{:02}:{:02}）", s / 3600, s / 60 % 60, s % 60)
        };
        parts.push(format!("过期 {}{note}", format(exp)));
    }
    if !signed {
        parts.push("无签名".into());
    }
    if parts.is_empty() {
        "解析成功".into()
    } else {
        parts.join("   ")
    }
}

pub fn is_hmac(alg: &str) -> bool {
    matches!(alg, "HS256" | "HS384" | "HS512")
}

pub fn is_rsa(alg: &str) -> bool {
    matches!(alg, "RS256" | "RS384" | "RS512")
}

fn hmac_key(alg: &str, secret: &str) -> Result<hmac::Key, String> {
    let algorithm = match alg {
        "HS256" => hmac::HMAC_SHA256,
        "HS384" => hmac::HMAC_SHA384,
        "HS512" => hmac::HMAC_SHA512,
        _ => return Err(format!("不支持的算法 {alg}")),
    };
    Ok(hmac::Key::new(algorithm, secret.as_bytes()))
}

/// The PKCS#1 key inside a "PUBLIC KEY", "RSA PUBLIC KEY" or "CERTIFICATE" block.
fn public_key(pem: &str) -> Result<Vec<u8>, String> {
    let mut label = "";
    let mut body = pem.trim();
    if let Some(begin) = body.find("-----BEGIN ") {
        let rest = &body[begin + 11..];
        let (name, rest) = rest.split_once("-----").ok_or("PEM 格式不完整")?;
        label = name;
        body = rest.split_once("-----END").ok_or("PEM 缺少 END 行")?.0;
    }
    if label.ends_with("PRIVATE KEY") {
        return Err("请填写公钥而不是私钥".into());
    }
    let text: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = STANDARD
        .decode(text)
        .map_err(|_| "公钥不是有效的 PEM / Base64")?;
    let from_spki = |spki: &SubjectPublicKeyInfo| {
        if spki.algorithm.algorithm.to_id_string() != "1.2.840.113549.1.1.1" {
            return Err("不是 RSA 公钥".to_string());
        }
        Ok(spki.subject_public_key.data.to_vec())
    };
    if label == "CERTIFICATE" {
        let (_, cert) = X509Certificate::from_der(&der).map_err(|_| "证书格式不正确")?;
        return from_spki(cert.public_key());
    }
    match SubjectPublicKeyInfo::from_der(&der) {
        Ok((_, spki)) => from_spki(&spki),
        // Otherwise a bare PKCS#1 key; ring rejects anything else when verifying.
        Err(_) if der.first() == Some(&0x30) => Ok(der),
        Err(_) => Err("公钥格式不正确".into()),
    }
}

/// Checks a three-part token; `key` is the HMAC secret or a PEM public key.
pub fn verify(alg: &str, token: &str, key: &str) -> Result<bool, String> {
    let (input, signature) = token.rsplit_once('.').ok_or("缺少签名段")?;
    let signature = from_base64url(signature)?;
    if is_hmac(alg) {
        let key = hmac_key(alg, key)?;
        return Ok(hmac::verify(&key, input.as_bytes(), &signature).is_ok());
    }
    let algorithm: &dyn signature::VerificationAlgorithm = match alg {
        "RS256" => &signature::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY,
        "RS384" => &signature::RSA_PKCS1_2048_8192_SHA384,
        "RS512" => &signature::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY,
        _ => return Err(format!("暂不支持校验 {alg} 签名")),
    };
    let key = signature::UnparsedPublicKey::new(algorithm, public_key(key)?);
    Ok(key.verify(input.as_bytes(), &signature).is_ok())
}

pub fn weak_secret(alg: &str, secret: &str) -> Option<String> {
    let bits: usize = alg.get(2..)?.parse().ok()?;
    let mut distinct: Vec<char> = secret.chars().collect();
    distinct.sort_unstable();
    distinct.dedup();
    if COMMON_SECRETS
        .iter()
        .any(|s| s.eq_ignore_ascii_case(secret.trim()))
    {
        Some("密钥是常见弱口令".into())
    } else if secret.len() * 8 < bits {
        Some(format!(
            "密钥只有 {} 字节，{alg} 建议至少 {} 字节",
            secret.len(),
            bits / 8
        ))
    } else if distinct.len() <= 3 {
        Some("密钥字符种类太少".into())
    } else {
        None
    }
}

/// Signs the edited header and payload; empty boxes get a minimal default.
pub fn sign(alg: &str, header: &str, payload: &str, secret: &str) -> Result<String, String> {
    let bad = |e: serde_json::Error| format!("头部或载荷不是有效的 JSON：{e}");
    let mut header: Value = if header.trim().is_empty() {
        json!({ "typ": "JWT" })
    } else {
        serde_json::from_str(header).map_err(bad)?
    };
    let Some(object) = header.as_object_mut() else {
        return Err("头部应是 JSON 对象".into());
    };
    object.insert("alg".into(), alg.into());
    let payload: Value = if payload.trim().is_empty() {
        json!({ "sub": "1234567890", "iat": Utc::now().timestamp() })
    } else {
        serde_json::from_str(payload).map_err(bad)?
    };
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(payload.to_string())
    );
    let signature = hmac::sign(&hmac_key(alg, secret)?, input.as_bytes());
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

#[cfg(test)]
#[path = "jwt_test.rs"]
mod tests;
