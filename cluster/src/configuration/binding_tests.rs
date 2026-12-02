use super::*;

const KEY_ID: &str = "kid-zerossl-0123";
const KEY: &str = "zWNDZM6eQGHWpSRTPal5eIUYFTu7EajVIoguys-_9wG44nMEtx3MUAsUDkMTQ12W";

fn configuration(account: &str) -> Configuration {
    toml::from_str(&format!(
        r#"
        [common]
        controls = [{{ name = "ctl-0", at = "10.0.0.1" }}]
        kek = "kek"
        node_key = "node"

        [[common.issuers]]
        kind = "acme"
        name = "zerossl"
        directory = "https://acme.zerossl.com/v2/DV90"
        challenge = "dns-01"
        account = {account}

        [own]
        name = "ctl-0"
        at = "10.0.0.1"
        "#
    ))
    .expect("the configuration reads")
}

fn account(configuration: &Configuration) -> &Account {
    match configuration.common.issuers.first() {
        Some(Issuer::Acme(acme)) => acme.account.as_ref().expect("it has an account"),
        _ => panic!("the issuer is an ACME one"),
    }
}

/// Neither the key id nor the key of a binding written in the configuration
/// is shown when the whole configuration is formatted for a log.
#[test]
fn a_formatted_configuration_shows_no_part_of_an_account_binding() {
    let given = configuration(&format!("{{ key_id = \"{KEY_ID}\", key = \"{KEY}\" }}"));
    let shown = format!("{given:?}");
    assert!(!shown.contains(KEY_ID), "{shown}");
    assert!(!shown.contains(KEY), "{shown}");
    assert!(!shown.contains(&KEY[..16]), "{shown}");
    let binding = account(&given).binding().expect("a given binding is had");
    assert_eq!(binding.key_id.expose(), KEY_ID);
    assert_eq!(binding.key.expose(), KEY);
}

/// A binding kept in a file is not read when the configuration is: a node
/// that gets the same common part never opens it, and only asking for the
/// binding reads it.
#[test]
fn a_binding_in_a_file_is_read_only_when_it_is_asked_for() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("zerossl.toml");
    let read = configuration(&format!("{{ file = \"{}\" }}", file.display()));
    assert_eq!(account(&read).key_id(), None);
    std::fs::write(&file, format!("key_id = \"{KEY_ID}\"\nkey = \"{KEY}\"\n")).unwrap();
    let shown = format!("{read:?}");
    assert!(!shown.contains(KEY_ID) && !shown.contains(KEY), "{shown}");
    let binding = account(&read).binding().expect("the file is read");
    assert_eq!(binding.key_id.expose(), KEY_ID);
    assert_eq!(binding.key.expose(), KEY);
    assert!(!format!("{binding:?}").contains(KEY));
}

/// What goes wrong with the file names the file and never what it holds.
#[test]
fn a_missing_or_unreadable_binding_file_is_an_error_that_names_it_and_not_its_contents() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.toml");
    let Err(why) = account(&configuration(&format!(
        "{{ file = \"{}\" }}",
        missing.display()
    )))
    .binding() else {
        panic!("a missing file binds nothing");
    };
    assert!(why.contains(&missing.display().to_string()), "{why}");
    let wrong = directory.path().join("wrong.toml");
    std::fs::write(
        &wrong,
        format!("key_id = \"{KEY_ID}\"\nsecret = \"{KEY}\"\n"),
    )
    .unwrap();
    let Err(why) = account(&configuration(&format!(
        "{{ file = \"{}\" }}",
        wrong.display()
    )))
    .binding() else {
        panic!("a file without a key binds nothing");
    };
    assert!(why.contains(&wrong.display().to_string()), "{why}");
    assert!(!why.contains(KEY) && !why.contains(KEY_ID), "{why}");
}

/// An account is one of the two shapes, and nothing else.
#[test]
fn an_account_is_given_or_in_a_file_and_nothing_else() {
    assert!(
        toml::from_str::<Configuration>(
            r#"
            [common]
            controls = [{ name = "ctl-0", at = "10.0.0.1" }]
            [[common.issuers]]
            kind = "acme"
            name = "zerossl"
            directory = "https://acme"
            challenge = "dns-01"
            account = { file = "/a", key = "b" }
            [own]
            name = "ctl-0"
            at = "10.0.0.1"
            "#
        )
        .is_err()
    );
}
