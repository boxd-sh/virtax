use super::*;

/// ZeroSSL writes an EAB HMAC key as base64url without padding, with `-` and
/// `_` among its letters; it is read as it is, padded, or as standard base64.
#[test]
fn a_zerossl_binding_key_is_read_as_zerossl_writes_it() {
    let bytes: Vec<u8> = (0..48u8)
        .map(|n| n.wrapping_mul(37).wrapping_add(250))
        .collect();
    let written = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes);
    assert!(written.contains('-') || written.contains('_'), "{written}");
    assert_eq!(binding_key(&written), Some(bytes.clone()));
    let padded = base64::engine::general_purpose::URL_SAFE.encode(&bytes[..47]);
    assert!(padded.ends_with('='), "{padded}");
    assert_eq!(binding_key(&padded), Some(bytes[..47].to_vec()));
    let standard = base64::engine::general_purpose::STANDARD.encode(&bytes);
    assert_eq!(binding_key(&standard), Some(bytes.clone()));
    assert_eq!(binding_key(&format!("  {written}\n")), Some(bytes));
    assert_eq!(binding_key("not base64 at all!"), None);
}

fn issuer(account: &str) -> Acme {
    toml::from_str(&format!(
        "name = \"zerossl\"\ndirectory = \"https://acme.zerossl.com/v2/DV90\"\nchallenge = \"dns-01\"\naccount = {account}\n"
    ))
    .expect("the issuer reads")
}

/// The binding of an issuer whose account is kept in a file is read from the
/// file when the account is made; a missing file is an error that names it.
#[test]
fn a_binding_kept_in_a_file_is_read_from_it_and_a_missing_one_is_named() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("zerossl.toml");
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 48]);
    std::fs::write(&file, format!("key_id = \"zs-kid\"\nkey = \"{key}\"\n")).unwrap();
    let kept = issuer(&format!("{{ file = \"{}\" }}", file.display()));
    assert!(binding(&kept).expect("the binding is read").is_some());
    let missing = issuer(&format!(
        "{{ file = \"{}\" }}",
        directory.path().join("gone.toml").display()
    ));
    let Err(why) = binding(&missing) else {
        panic!("a missing file binds nothing");
    };
    assert!(why.contains("gone.toml"), "{why}");
}
