use prost_reflect::DynamicMessage;
use serde_json::{Value, json};
use virtax_client::shape::{self, Said};
use virtax_cluster_proto::{Certificate, Host, Person, Placed, certificate, host};
use virtax_control_api::access::{MeAnswer, me_answer};
use virtax_control_api::disk::{FromImageRequest, credentials};
use virtax_control_api::host::{CreateRequest as HostRequest, certificate_choice};
use virtax_control_api::inside::{ExecRequest, Written, exec_request, written};
use virtax_control_api::machine::{CreateRequest, PlugRequest};
use virtax_machine::proto::{SecretRef, Shape, start};

fn dynamic<M: prost::Message>(message: &M, name: &str) -> DynamicMessage {
    let descriptor = shape::descriptor(name).expect("the control API has the message");
    DynamicMessage::decode(descriptor, message.encode_to_vec().as_slice()).expect("it decodes")
}

fn json_of<M: prost::Message>(message: &M, name: &str) -> Value {
    shape::answer_to_json(&dynamic(message, name))
}

fn back<M: prost::Message + Default>(json: Value, name: &str) -> M {
    let descriptor = shape::descriptor(name).expect("the control API has the message");
    shape::from_json(descriptor, json)
        .expect("the JSON is the message's shape")
        .transcode_to()
        .expect("it decodes")
}

fn me(with: me_answer::With) -> MeAnswer {
    MeAnswer {
        person: Some(Person {
            id: "p-1".to_owned(),
            email: "laur@boxd.sh".to_owned(),
            name: None,
        }),
        with: Some(with),
    }
}

#[test]
fn who_is_calling_is_with_a_session_or_a_key() {
    let session = me(me_answer::With::Session(true));
    let key = me(me_answer::With::Key("k-1".to_owned()));

    let session_json = json_of(&session, "virtax.control.access.MeAnswer");
    let key_json = json_of(&key, "virtax.control.access.MeAnswer");

    assert_eq!(session_json["with"], "session");
    assert_eq!(key_json["with"], "k-1");
    assert_eq!(
        session_json["person"],
        json!({ "id": "p-1", "email": "laur@boxd.sh" })
    );
    assert_eq!(
        back::<MeAnswer>(session_json, "virtax.control.access.MeAnswer"),
        session
    );
    assert_eq!(
        back::<MeAnswer>(key_json, "virtax.control.access.MeAnswer"),
        key
    );
}

fn plugged(request: Value) -> Value {
    let plugged: PlugRequest = back(request, "virtax.control.machine.PlugRequest");
    let placed = Placed {
        id: plugged.machine,
        shape: Some(Shape {
            devices: plugged.device.into_iter().collect(),
            ..Shape::default()
        }),
        ..Placed::default()
    };
    json_of(&placed, "virtax.cluster.Placed")
}

#[test]
fn egress_is_true_false_or_rules_with_ports_or_ranges() {
    let device = json!({
        "kind": "net",
        "name": "eth0",
        "network": "n-1",
        "egress": [
            { "action": "allow", "to": "10.0.0.0/8", "protocol": "tcp", "ports": [22, { "from": 8000, "to": 8999 }] },
            { "action": "deny", "to": "0.0.0.0/0" },
        ],
    });

    let ruled = plugged(json!({ "machine": "m-1", "device": device }));
    let open = plugged(
        json!({ "machine": "m-1", "device": { "kind": "net", "name": "eth1", "network": "n-1", "egress": true } }),
    );
    let closed = plugged(
        json!({ "machine": "m-1", "device": { "kind": "net", "name": "eth1", "network": "n-1", "egress": false } }),
    );

    let mut expected = device;
    expected["egress"][1]["ports"] = json!([]);
    expected["names"] = json!([]);
    assert_eq!(ruled["shape"]["devices"][0], expected);
    assert_eq!(open["shape"]["devices"][0]["egress"], true);
    assert_eq!(closed["shape"]["devices"][0]["egress"], false);
}

fn created(request: Value) -> Value {
    let created: CreateRequest = back(request, "virtax.control.machine.CreateRequest");
    let placed = match created.start.and_then(|start| start.from) {
        Some(start::From::Oci(oci)) => Placed {
            id: format!("oci:{}", oci.disk),
            shape: oci.size.map(|size| Shape {
                cpus: size.cpus,
                memory: size.memory,
                ..Shape::default()
            }),
            inside: oci.inside,
            ..Placed::default()
        },
        Some(start::From::Efi(efi)) => Placed {
            id: format!("efi:{}", efi.disk),
            ..Placed::default()
        },
        Some(start::From::Point(point)) => Placed {
            id: format!("point:{}:{}", point.point, point.disk),
            ..Placed::default()
        },
        None => Placed::default(),
    };
    json_of(
        &Placed {
            name: created
                .described
                .and_then(|described| described.name)
                .unwrap_or_default(),
            ..placed
        },
        "virtax.cluster.Placed",
    )
}

#[test]
fn a_machine_starts_from_a_disk_or_a_point_with_its_size_and_inside_beside() {
    let given = json!({
        "from": { "kind": "oci", "disk": "d-1" },
        "cpus": 2,
        "memory": 1024,
        "command": ["nginx"],
        "workdir": "/srv",
        "env": { "MODE": "prod", "TOKEN": { "store": "s-1", "name": "token" } },
        "envFrom": ["s-2"],
        "services": [],
        "name": "web-1",
    });

    let oci = created(given.clone());
    let point = created(json!({ "from": { "point": "p-1", "disk": "d-2" } }));
    let efi =
        created(json!({ "from": { "kind": "efi", "disk": "d-3" }, "cpus": 1, "memory": 512 }));

    assert_eq!(oci["id"], "oci:d-1");
    assert_eq!(oci["name"], "web-1");
    assert_eq!(oci["shape"]["cpus"], 2);
    assert_eq!(oci["shape"]["memory"], 1024);
    assert_eq!(
        oci["inside"],
        json!({
            "command": ["nginx"],
            "args": [],
            "workdir": "/srv",
            "env": { "MODE": "prod", "TOKEN": { "store": "s-1", "name": "token" } },
            "envFrom": ["s-2"],
            "files": [],
            "services": [],
        })
    );
    assert_eq!(point["id"], "point:p-1:d-2");
    assert_eq!(efi["id"], "efi:d-3");
    let written = shape::to_json(&dynamic(
        &back::<CreateRequest>(given.clone(), "virtax.control.machine.CreateRequest"),
        "virtax.control.machine.CreateRequest",
    ));
    for key in [
        "from", "cpus", "memory", "command", "workdir", "env", "envFrom", "services", "name",
    ] {
        assert_eq!(written[key], given[key], "{key}");
    }
}

fn from_image(request: Value) -> (String, String) {
    let asked: FromImageRequest = back(request, "virtax.control.disk.FromImageRequest");
    let credentials = asked.credentials.unwrap_or_default();
    let password = match credentials.password {
        Some(credentials::Password::Text(text)) => format!("text:{text}"),
        Some(credentials::Password::Secret(reference)) => {
            format!("secret:{}/{}", reference.store, reference.name)
        }
        None => "none".to_owned(),
    };
    (password, credentials.username)
}

#[test]
fn a_password_is_a_text_or_a_secret() {
    let text = from_image(
        json!({ "image": "ubuntu:24.04", "credentials": { "username": "me", "password": "hunter2" } }),
    );
    let kept = from_image(
        json!({ "image": "ubuntu:24.04", "credentials": { "username": "me", "password": { "store": "s", "name": "pw" } } }),
    );

    assert_eq!(text, ("text:hunter2".to_owned(), "me".to_owned()));
    assert_eq!(kept.0, "secret:s/pw");
}

fn host_created(request: Value) -> Value {
    let asked: HostRequest = back(request, "virtax.control.host.CreateRequest");
    let (certificate, dns) = match asked.certificate.and_then(|choice| choice.choice) {
        Some(certificate_choice::Choice::Certificate(id)) => (
            Some(id),
            host::Dns::Cluster(host::ByCluster {
                zone: "z-1".to_owned(),
            }),
        ),
        Some(certificate_choice::Choice::Issuer(issuer)) => (
            Some(format!("from:{issuer}")),
            host::Dns::Owner(host::ByOwner {
                addresses: vec!["203.0.113.7".to_owned()],
            }),
        ),
        None => (
            None,
            host::Dns::Owner(host::ByOwner {
                addresses: Vec::new(),
            }),
        ),
    };
    let made = Host {
        id: "h-1".to_owned(),
        hostname: asked.hostname,
        certificate,
        from: asked.from.map(|from| from.blocks).unwrap_or_default(),
        dns: Some(dns),
        ..Host::default()
    };
    let shaped = json_of(&made, "virtax.cluster.Host");
    assert_eq!(back::<Host>(shaped.clone(), "virtax.cluster.Host"), made);
    shaped
}

#[test]
fn a_host_names_a_certificate_or_an_issuer_and_says_who_keeps_its_name() {
    let to = json!({ "machine": "m-1", "port": 80 });

    let named = host_created(
        json!({ "hostname": "a.example.com", "to": to, "certificate": "c-1", "from": ["10.0.0.0/8"] }),
    );
    let issued = host_created(
        json!({ "hostname": "b.example.com", "to": to, "certificate": { "issuer": "letsencrypt" } }),
    );

    assert_eq!(named["certificate"], "c-1");
    assert_eq!(named["from"], json!(["10.0.0.0/8"]));
    assert_eq!(named["dns"], json!({ "by": "cluster", "zone": "z-1" }));
    assert_eq!(issued["certificate"], "from:letsencrypt");
    assert_eq!(
        issued["dns"],
        json!({ "by": "owner", "addresses": ["203.0.113.7"] })
    );
}

fn certificate(id: &str) -> Certificate {
    let source = match id {
        "made-elsewhere" => certificate::Source::Secrets(certificate::FromSecrets {
            certificate: Some(SecretRef {
                store: "tls".to_owned(),
                name: "cert".to_owned(),
            }),
            key: Some(SecretRef {
                store: "tls".to_owned(),
                name: "key".to_owned(),
            }),
        }),
        _ => certificate::Source::Issuer(certificate::FromIssuer {
            issuer: "letsencrypt".to_owned(),
        }),
    };
    Certificate {
        id: id.to_owned(),
        source: Some(source),
        ..Certificate::default()
    }
}

#[test]
fn a_certificate_says_where_it_comes_from() {
    let elsewhere = json_of(&certificate("made-elsewhere"), "virtax.cluster.Certificate");
    let issued = json_of(&certificate("c-2"), "virtax.cluster.Certificate");

    assert_eq!(
        elsewhere["source"],
        json!({
            "kind": "secrets",
            "certificate": { "store": "tls", "name": "cert" },
            "key": { "store": "tls", "name": "key" },
        })
    );
    assert_eq!(
        issued["source"],
        json!({ "kind": "issuer", "issuer": "letsencrypt" })
    );
    assert!(issued.get("issuer").is_none(), "{issued}");
    assert_eq!(
        back::<Certificate>(elsewhere, "virtax.cluster.Certificate"),
        certificate("made-elsewhere")
    );
    assert_eq!(
        back::<Certificate>(issued, "virtax.cluster.Certificate"),
        certificate("c-2")
    );
}

#[test]
fn a_command_is_run_with_its_exec_beside_the_machine() {
    let asked: ExecRequest = shape::said(
        &json!({ "machine": "m-1", "command": ["ls", "-l"], "cwd": "/" }),
        "virtax.control.inside.ExecRequest",
        Said::First,
    )
    .expect("exec starts")
    .transcode_to()
    .expect("it decodes");
    let Some(exec_request::Request::Start(start)) = asked.request else {
        panic!("the first message starts");
    };
    let exec = start.exec.unwrap_or_default();
    let said = format!(
        "{} {} {:?}",
        start.machine,
        exec.command.join(" "),
        exec.cwd
    );
    let written = Written {
        written: Some(written::Written::Output(said.into_bytes())),
    };

    assert_eq!(
        json_of(&written, "virtax.control.inside.Written"),
        json!({ "output": "bS0xIGxzIC1sIFNvbWUoIi8iKQ==" })
    );
}
