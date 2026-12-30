use super::*;

fn attribute(kind: u16, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(NLA_HEADER + payload.len()).expect("a short attribute");
    let mut bytes = length.to_ne_bytes().to_vec();
    bytes.extend_from_slice(&kind.to_ne_bytes());
    bytes.extend_from_slice(payload);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
    bytes
}

const NESTED: u16 = 0x8000;

/// A dump's message of one UDP connection from `source` to `destination`,
/// in zone `zone` when given, as the kernel writes it.
fn message(source: Ipv4Addr, destination: Ipv4Addr, zone: Option<u16>) -> (Vec<u8>, Vec<u8>) {
    let ip = attribute(
        CTA_TUPLE_IP | NESTED,
        &[
            attribute(CTA_IP_V4_SRC, &source.octets()),
            attribute(CTA_IP_V4_DST, &destination.octets()),
        ]
        .concat(),
    );
    let proto = attribute(
        2 | NESTED,
        &[
            attribute(1, &[17]),
            attribute(2, &5555_u16.to_be_bytes()),
            attribute(3, &7000_u16.to_be_bytes()),
        ]
        .concat(),
    );
    let original = attribute(
        CTA_TUPLE_ORIG | NESTED,
        &[ip.clone(), proto.clone()].concat(),
    );
    let reply = attribute(2 | NESTED, &[ip, proto].concat());
    let zone = zone.map(|zone| attribute(CTA_ZONE, &zone.to_be_bytes()));
    let mut names = original.clone();
    let mut body = vec![AF_INET, 0, 0, 0];
    body.extend_from_slice(&original);
    body.extend_from_slice(&reply);
    if let Some(zone) = &zone {
        body.extend_from_slice(zone);
        names.extend_from_slice(zone);
    }
    let length = u32::try_from(NLMSG_HEADER + body.len()).expect("short");
    let mut bytes = length.to_ne_bytes().to_vec();
    bytes.extend_from_slice(&((NFNL_SUBSYS_CTNETLINK << 8) | IPCTNL_MSG_CT_NEW).to_ne_bytes());
    bytes.extend_from_slice(&0_u16.to_ne_bytes());
    bytes.extend_from_slice(&7_u32.to_ne_bytes());
    bytes.extend_from_slice(&0_u32.to_ne_bytes());
    bytes.extend_from_slice(&body);
    (bytes, names)
}

/// A dump's connection is read by its original tuple, and what names it is
/// kept whole (the zone too) to be given back to delete it.
#[test]
fn a_tracked_connection_is_read_by_its_original_tuple_and_kept_whole_to_delete() {
    let source = Ipv4Addr::new(10, 64, 0, 6);
    let destination = Ipv4Addr::new(198, 51, 100, 2);
    for zone in [None, Some(3)] {
        let (bytes, names) = message(source, destination, zone);
        let read = messages(&bytes).expect("it reads");
        assert_eq!(read.len(), 1);
        let (kind, sequence, body) = read[0];
        assert_eq!(kind, (NFNL_SUBSYS_CTNETLINK << 8) | IPCTNL_MSG_CT_NEW);
        assert_eq!(sequence, 7);
        assert_eq!(
            tracked_of(&body[NFGENMSG..]),
            Some(Tracked {
                source,
                destination,
                names,
            }),
            "zone {zone:?}"
        );
    }
}

/// Two messages in one read are both read; a message longer than what was
/// read is refused, never read past.
#[test]
fn a_read_holds_messages_one_after_another_and_none_is_read_past_its_end() {
    let (one, _) = message(
        Ipv4Addr::new(10, 64, 0, 6),
        Ipv4Addr::new(198, 51, 100, 2),
        None,
    );
    let (two, _) = message(
        Ipv4Addr::new(10, 64, 0, 7),
        Ipv4Addr::new(198, 51, 100, 2),
        None,
    );
    let both = [one.clone(), two].concat();
    assert_eq!(messages(&both).expect("they read").len(), 2);
    assert!(messages(&one[..one.len() - 1]).is_err());
}

/// A kernel that refuses ctnetlink is taken to lack it only when it takes no
/// modules, or its configuration leaves it out and no module for it is
/// installed; in every other case it is not known to.
#[test]
fn a_kernel_lacks_ctnetlink_only_where_no_module_for_it_can_be_loaded() {
    let module = "lib/modules/6.1.0-test/kernel/net/netfilter/nf_conntrack_netlink.ko.xz";
    let at = |files: &[(&str, &[u8])]| {
        let root = tempfile::tempdir().expect("a directory");
        for (path, bytes) in files {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a directory")).expect("made");
            std::fs::write(path, bytes).expect("written");
        }
        lacking_at(root.path())
    };
    let gz = |text: &str| {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(text.as_bytes()).expect("compressed");
        encoder.finish().expect("compressed")
    };
    let modules: (&str, &[u8]) = ("proc/modules", b"");
    let release: (&str, &[u8]) = ("proc/sys/kernel/osrelease", b"6.1.0-test\n");
    let without: (&str, &[u8]) = (
        "boot/config-6.1.0-test",
        b"# CONFIG_NF_CT_NETLINK is not set\n",
    );
    assert_eq!(
        at(&[("proc/self/stat", b"")]),
        Err(Unloaded::PartialProc),
        "a /proc mounted with subset=pid shows neither /proc/modules nor /proc/sys: no proof"
    );
    assert_eq!(at(&[release]), Ok(Lacking::TakesNoModules));
    assert_eq!(
        at(&[release, ("proc/sys/kernel/modprobe", b"/sbin/modprobe\n")]),
        Err(Unloaded::ConfigUnread),
        "a kernel that names its modprobe takes modules"
    );
    for bad in [&b"../6.1.0-test\n"[..], b"6.1/0\n", b"\n", b".."] {
        assert_eq!(
            at(&[modules, ("proc/sys/kernel/osrelease", bad)]),
            Err(Unloaded::ReleaseUnread),
            "{bad:?}"
        );
    }
    assert_eq!(at(&[modules, release, without]), Ok(Lacking::BuiltWithout));
    let config_gz = gz("CONFIG_NF_CONNTRACK=y\n# CONFIG_NF_CT_NETLINK is not set\n");
    assert_eq!(
        at(&[modules, release, ("proc/config.gz", &config_gz)]),
        Ok(Lacking::BuiltWithout),
        "/proc/config.gz read"
    );
    assert_eq!(
        at(&[modules, release, without, (module, b"")]),
        Err(Unloaded::ModuleThere)
    );
    assert_eq!(
        at(&[
            modules,
            release,
            ("boot/config-6.1.0-test", b"CONFIG_NF_CT_NETLINK=m\n")
        ]),
        Err(Unloaded::BuiltAsModule)
    );
    let module_gz = gz("CONFIG_NF_CT_NETLINK=m\n");
    assert_eq!(
        at(&[modules, release, ("proc/config.gz", &module_gz)]),
        Err(Unloaded::BuiltAsModule)
    );
    assert_eq!(
        at(&[
            modules,
            release,
            ("boot/config-6.1.0-test", b"CONFIG_NF_CT_NETLINK=y\n")
        ]),
        Err(Unloaded::BuiltIn)
    );
    assert_eq!(at(&[modules, release]), Err(Unloaded::ConfigUnread));
    assert_eq!(at(&[modules]), Err(Unloaded::PartialProc));
    assert_eq!(at(&[]), Err(Unloaded::PartialProc), "no /proc to tell by");
}
