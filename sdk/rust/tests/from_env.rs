#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, placed};
use virtax::{Api, ApiKey, Client, Error, Invalid};
use virtax_machine::proto as model;

fn set(variable: &str, value: Option<&str>) {
    // SAFETY: this test binary has one test, and nothing else reads or writes the environment while it runs.
    unsafe {
        match value {
            Some(value) => std::env::set_var(variable, value),
            None => std::env::remove_var(variable),
        }
    }
}

fn invalid(result: Result<Client, Error>) -> Invalid {
    match result {
        Err(Error::Invalid(invalid)) => invalid,
        other => panic!("not an invalid failure: {other:?}"),
    }
}

#[tokio::test]
async fn a_client_from_the_environment_reads_the_api_and_the_key_where_vx_does() {
    let (fake, _) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    fake.forget_calls();

    set("VIRTAX_API", None);
    set("VIRTAX_API_KEY", Some("secret"));
    assert_eq!(
        invalid(Client::from_env().await),
        Invalid::NoApi {
            variable: "VIRTAX_API".into()
        }
    );
    set("VIRTAX_API", Some(""));
    assert!(matches!(
        invalid(Client::from_env().await),
        Invalid::NoApi { .. }
    ));
    assert!(fake.methods().is_empty());

    set("VIRTAX_API", Some("not a name"));
    assert_eq!(
        invalid(Client::from_env().await),
        Invalid::NotReadable {
            variable: "VIRTAX_API".into()
        }
    );
    set("VIRTAX_API", Some(&fake.at().to_string()));
    set("VIRTAX_API_KEY", Some("not a secret"));
    assert_eq!(
        invalid(Client::from_env().await),
        Invalid::NotReadable {
            variable: "VIRTAX_API_KEY".into()
        }
    );

    set("VIRTAX_API_KEY", Some("secret"));
    let client = Client::from_env().await.unwrap();
    assert_eq!(
        client.machines().get("mch_1").await.unwrap().id.as_str(),
        "mch_1"
    );
    set("VIRTAX_API_KEY", Some(""));
    Client::from_env().await.unwrap();

    let api: Api = fake.at().to_string().parse().unwrap();
    set("VIRTAX_API", Some("not a name"));
    set("VIRTAX_API_KEY", Some("secret"));
    let given_api = Client::builder().api(api.clone()).await.unwrap();
    assert_eq!(
        given_api.machines().get("mch_1").await.unwrap().id.as_str(),
        "mch_1"
    );

    set("VIRTAX_API", Some(&fake.at().to_string()));
    set("VIRTAX_API_KEY", Some("not a secret"));
    let key: ApiKey = "secret".parse().unwrap();
    let given_key = Client::builder().proof(key.clone()).await.unwrap();
    assert_eq!(
        given_key.machines().get("mch_1").await.unwrap().id.as_str(),
        "mch_1"
    );
    assert_eq!(
        invalid(Client::builder().api(api.clone()).await),
        Invalid::NotReadable {
            variable: "VIRTAX_API_KEY".into()
        }
    );

    set("VIRTAX_API", None);
    set("VIRTAX_API_KEY", None);
    assert!(matches!(
        invalid(Client::builder().proof(key.clone()).await),
        Invalid::NoApi { .. }
    ));
    Client::builder().api(api).proof(key).await.unwrap();
}
