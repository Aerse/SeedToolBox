use crate::jwt::*;

// The token shown on jwt.io.
const TOKEN: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

#[test]
fn decodes_verifies_and_signs() {
    let d = decode(TOKEN).unwrap();
    assert!(d.signed);
    assert_eq!(d.alg, "HS256");
    assert_eq!(d.payload["name"], "John Doe");
    let ok = verify("HS256", TOKEN, "your-256-bit-secret").unwrap();
    assert!(ok);
    assert!(!verify("HS256", TOKEN, "other").unwrap());
    let token = sign(
        "HS256",
        &d.header.to_string(),
        &d.payload.to_string(),
        "your-256-bit-secret",
    );
    assert_eq!(token.unwrap(), TOKEN);
    assert!(weak_secret("HS256", "secret").is_some());
    assert!(weak_secret("HS256", "abcdefghijklmnopqrstuvwxyz012345").is_none());
    assert!(describe(&d.payload, true).starts_with("签发 2018-01-18"));
}

#[test]
fn rejects_private_keys_and_garbage() {
    assert!(
        verify(
            "RS256",
            TOKEN,
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----"
        )
        .is_err()
    );
    assert!(verify("RS256", TOKEN, "not a key!").is_err());
    assert!(decode("abc").is_err());
}
