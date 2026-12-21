//! A bucket of an S3-compatible store as a pool volume: taken with no target, written into every worker's storage
//! configuration as the file gives it, key included, refused where two volumes would write over each other, taken by
//! a single node in place of its file or beside it, and said by the dry run without its key.

use tempfile::TempDir;

use crate::render::{RenderedCluster, render_all};
use crate::spec::ClusterSpec;
use crate::state::ClusterState;
use crate::up::dry_run_buckets;

const CONTROL: &str = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;

const SECRET: &str = "s3cr3t-never-said";

/// A pool volume `name` that is a bucket, under `prefix`, with a key where `keyed`.
fn bucket(name: &str, bucket: &str, prefix: &str, keyed: bool) -> String {
    format!(
        r#"
[worker.storage.pools.{name}]
endpoint = "https://s3express-euc1-az1.eu-central-1.amazonaws.com"
bucket = "{bucket}"
prefix = "{prefix}"
region = "eu-central-1"
size = "1TiB"
{}"#,
        if keyed {
            format!("key = {{ id = \"AKIAEXAMPLE\", secret = \"{SECRET}\" }}")
        } else {
            String::new()
        }
    )
}

fn worker(name: &str, host: u8, pools: &str) -> String {
    format!(
        "\n[[worker]]\nname = \"{name}\"\nssh = \"ubuntu@10.0.0.{host}\"\nat = \"10.0.0.{host}\"\n{pools}"
    )
}

fn parsed(input: &str) -> anyhow::Result<ClusterSpec> {
    ClusterSpec::parse(input)
}

fn rendered(spec: &ClusterSpec) -> RenderedCluster {
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), spec.cluster.issuers.is_empty())
        .expect("init state");
    render_all(spec, &state).expect("renders")
}

#[test]
fn a_cluster_whose_pool_is_a_bucket_names_no_target_and_each_worker_s_storage_has_the_bucket_key_included()
 {
    let pools = bucket(
        "data",
        "virtax-pool--euc1-az1--x-s3",
        "cluster-a/data",
        true,
    );
    let spec = parsed(&format!(
        "{CONTROL}{}{}",
        worker("worker-0", 2, &pools),
        worker("worker-1", 3, &pools)
    ))
    .expect("a pool of buckets alone needs no target, host id or NQN");
    let rendered = rendered(&spec);
    for files in &rendered.workers {
        let storage: toml::Table = toml::from_str(&files.storage_toml).expect("storage.toml");
        assert!(
            !storage.contains_key("target"),
            "no target: {}",
            files.storage_toml
        );
        let data = storage["pools"]["data"].as_table().expect("the pool");
        assert_eq!(
            data["endpoint"].as_str(),
            Some("https://s3express-euc1-az1.eu-central-1.amazonaws.com")
        );
        assert_eq!(data["bucket"].as_str(), Some("virtax-pool--euc1-az1--x-s3"));
        assert_eq!(data["prefix"].as_str(), Some("cluster-a/data"));
        assert_eq!(data["region"].as_str(), Some("eu-central-1"));
        assert_eq!(data["size"].as_integer(), Some(1 << 40));
        assert_eq!(data["key"]["id"].as_str(), Some("AKIAEXAMPLE"));
        assert_eq!(data["key"]["secret"].as_str(), Some(SECRET));
        let fields: Vec<&str> = data.keys().map(String::as_str).collect();
        assert_eq!(
            fields,
            ["bucket", "endpoint", "key", "prefix", "region", "size"],
            "the storage server's fields alone"
        );
    }
}

#[test]
fn a_bucket_without_a_key_is_written_without_one() {
    let spec = parsed(&format!(
        "{CONTROL}{}",
        worker("worker-0", 2, &bucket("data", "b", "p", false))
    ))
    .expect("a bucket without a key");
    let storage: toml::Table =
        toml::from_str(&rendered(&spec).workers[0].storage_toml).expect("storage.toml");
    assert!(
        !storage["pools"]["data"]
            .as_table()
            .expect("the pool")
            .contains_key("key")
    );
}

#[test]
fn a_bucket_said_once_in_the_cluster_part_reaches_every_worker_key_included() {
    let input = format!(
        r#"
[cluster]
[cluster.worker.storage.pools.data]
endpoint = "https://s3.eu-central-1.amazonaws.com"
bucket = "b"
prefix = "p"
region = "eu-central-1"
size = "1TiB"
key = {{ id = "AKIAEXAMPLE", secret = "{SECRET}" }}
{CONTROL}{}{}"#,
        worker("worker-0", 2, ""),
        worker("worker-1", 3, "")
    );
    let spec = parsed(&input).expect("a bucket in the cluster part");
    for files in &rendered(&spec).workers {
        assert!(
            files.storage_toml.contains(SECRET),
            "{}",
            files.storage_toml
        );
    }
}

#[test]
fn two_pool_volumes_on_one_bucket_with_the_same_prefix_or_one_under_the_other_are_refused_naming_both()
 {
    let clash = |second: &str| {
        let pools = format!(
            "{}{}",
            bucket("data", "b", "cluster/data", false),
            bucket("more", "b", second, false)
        );
        parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools)))
    };
    assert_eq!(
        clash("cluster/data")
            .expect_err("the same prefix")
            .to_string(),
        "pool volumes 'data' (bucket b, prefix cluster/data) and 'more' (bucket b, prefix cluster/data) name one bucket with the same prefix, so they would write over each other: give each a prefix of its own beside the other's"
    );
    for nested in ["cluster/data/more", "cluster", "cluster/"] {
        let said = clash(nested)
            .expect_err("one prefix under the other")
            .to_string();
        assert!(
            said.contains("one prefix under the other")
                && said.contains("'data'")
                && said.contains("'more'"),
            "{said}"
        );
    }
    assert!(
        clash("cluster/data/")
            .expect_err("a trailing slash is the same prefix")
            .to_string()
            .contains("the same prefix")
    );
    for apart in ["cluster/database", "cluster/more", "other"] {
        assert!(clash(apart).is_ok(), "{apart} is a prefix of its own");
    }
    let pools = format!(
        "{}{}",
        bucket("data", "b", "p", false),
        bucket("more", "c", "p", false)
    );
    assert!(
        parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools))).is_ok(),
        "two buckets"
    );
}

#[test]
fn a_bucket_is_refused_before_any_change_where_the_storage_server_would_refuse_it() {
    let with = |field: &str, value: &str| {
        let pool = bucket("data", "b", "p", false).replacen(
            &format!("\n{field} = "),
            &format!("\n{field} = {value}\n#"),
            1,
        );
        parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pool)))
            .expect_err("refused")
            .to_string()
    };
    assert_eq!(
        with("endpoint", "\"http://s3.example\""),
        "worker 'worker-0' storage.pools.data.endpoint must be an https:// URL (got \"http://s3.example\")"
    );
    assert!(with("prefix", "\"\"").contains("storage.pools.data.prefix"));
    assert!(with("prefix", "\"/\"").contains("storage.pools.data.prefix"));
    assert!(with("bucket", "\"\"").contains("storage.pools.data.bucket"));
    assert!(with("region", "\"\"").contains("storage.pools.data.region"));
    assert!(with("size", "0").contains("storage.pools.data.size"));
}

/// A single node, the one worker of its cluster, takes a bucket in place of its file or beside it.
#[test]
fn a_single_node_takes_a_bucket_in_place_of_its_file_or_beside_it() {
    let file =
        "\n[worker.storage.pools.local]\nfile = \"/var/lib/virtax/pool.img\"\nsize = \"32GiB\"\n";
    for pools in [
        bucket("data", "b", "p", false),
        format!("{file}{}", bucket("data", "b", "p", false)),
    ] {
        let spec = parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools))).expect("taken");
        let storage: toml::Table =
            toml::from_str(&rendered(&spec).workers[0].storage_toml).expect("storage.toml");
        assert!(storage["pools"]["data"].get("bucket").is_some());
        assert!(!storage.contains_key("target"));
    }
}

#[test]
fn the_dry_run_says_each_bucket_s_name_and_prefix_and_never_its_key() {
    let pools = format!(
        "{}{}",
        bucket("data", "b", "cluster/data", true),
        bucket("more", "c", "x", false)
    );
    let spec = parsed(&format!(
        "{CONTROL}{}{}",
        worker("worker-0", 2, &pools),
        worker("worker-1", 3, &pools)
    ))
    .expect("taken");
    let said = dry_run_buckets(&spec);
    assert_eq!(
        said,
        [
            "  pool data: store = \"s3\", bucket b, prefix cluster/data",
            "  pool more: store = \"s3\", bucket c, prefix x"
        ]
    );
    assert!(
        said.iter()
            .all(|line| !line.contains(SECRET) && !line.contains("AKIAEXAMPLE"))
    );
    assert!(
        !format!("{spec:?}").contains(SECRET),
        "the file as debugged says no key"
    );
}

/// One pool name is one volume: two workers that name `data` with another bucket, prefix, endpoint or region are
/// refused before any host is changed, naming both and what differs; another key each is taken.
#[test]
fn one_pool_name_written_with_another_bucket_prefix_endpoint_or_region_on_two_workers_is_refused() {
    let first = bucket("data", "virtax-pool", "cluster-a/data", false);
    let differs = |second: String, what: &str, was: &str, is: &str| {
        let said = parsed(&format!(
            "{CONTROL}{}{}",
            worker("worker-0", 2, &first),
            worker("worker-1", 3, &second)
        ))
        .expect_err("one name, two volumes")
        .to_string();
        assert!(
            said.starts_with(&format!(
                "pool 'data' names {what} {was} on worker 'worker-0' and {what} {is} on worker 'worker-1': the cluster holds one pool volume by each name"
            )),
            "{said}"
        );
    };
    differs(
        bucket("data", "another-pool", "cluster-a/data", false),
        "bucket",
        "virtax-pool",
        "another-pool",
    );
    differs(
        bucket("data", "virtax-pool", "cluster-b/data", false),
        "prefix",
        "cluster-a/data",
        "cluster-b/data",
    );
    differs(
        first.replace(
            "https://s3express-euc1-az1.eu-central-1.amazonaws.com",
            "https://s3.eu-central-1.amazonaws.com",
        ),
        "endpoint",
        "https://s3express-euc1-az1.eu-central-1.amazonaws.com",
        "https://s3.eu-central-1.amazonaws.com",
    );
    differs(
        first.replace("region = \"eu-central-1\"", "region = \"eu-west-1\""),
        "region",
        "eu-central-1",
        "eu-west-1",
    );

    let keyed = bucket("data", "virtax-pool", "cluster-a/data", true);
    let slash = bucket("data", "virtax-pool", "cluster-a/data/", false);
    for second in [keyed, slash] {
        assert!(
            parsed(&format!(
                "{CONTROL}{}{}",
                worker("worker-0", 2, &first),
                worker("worker-1", 3, &second)
            ))
            .is_ok(),
            "a key of its own, or a trailing slash, names the same volume"
        );
    }
}

/// A pool that is a bucket on one worker and not on another is one name for two volumes too.
#[test]
fn one_pool_name_a_bucket_on_one_worker_and_not_on_another_is_refused() {
    let namespace = "\n[worker.storage.target]\npaths = [\"10.0.0.10:4420\"]\nsubsystem = \"nqn.2024-08.example:block\"\nhost_nqn = \"nqn.2014-08.example:worker-1\"\nhost_id = \"00000000-0000-4000-8000-000000000003\"\n\n[worker.storage.pools.data]\nnguid = \"00000000-0000-4000-8000-0000000000aa\"\n";
    let said = parsed(&format!(
        "{CONTROL}{}{}",
        worker("worker-0", 2, &bucket("data", "b", "p", false)),
        worker("worker-1", 3, namespace)
    ))
    .expect_err("a bucket and a namespace under one name")
    .to_string();
    assert!(
        said.contains("pool 'data' is a bucket on worker 'worker-0' and not on worker 'worker-1'"),
        "{said}"
    );
}

/// `store = "s3"` names the store a bucket is in, and a bucket with no store named is the same volume: the file is
/// taken either way, and every node's configuration is given the same bytes, with no store in them.
#[test]
fn a_bucket_with_store_s3_and_one_with_no_store_are_the_same_volume_down_to_each_node_s_configuration()
 {
    let without = bucket("data", "virtax-pool", "cluster-a/data", true);
    let with = without.replacen("\nbucket = ", "\nstore = \"s3\"\nbucket = ", 1);
    assert_ne!(with, without, "the file names the store");
    let rendered_of = |pools: &str| {
        let spec = parsed(&format!(
            "{CONTROL}{}{}",
            worker("worker-0", 2, pools),
            worker("worker-1", 3, pools)
        ))
        .expect("a bucket, its store named or not");
        rendered(&spec)
            .workers
            .into_iter()
            .map(|files| files.storage_toml)
            .collect::<Vec<_>>()
    };
    let (named, unnamed) = (rendered_of(&with), rendered_of(&without));
    assert_eq!(named, unnamed, "each node is given the same configuration");
    assert!(
        named.iter().all(|toml| !toml.contains("store")),
        "{named:?}"
    );
}

/// A store other than "s3" is refused before any change, saying what it may be.
#[test]
fn a_bucket_naming_another_store_is_refused_in_words() {
    for store in ["S3", ""] {
        let pool = bucket("data", "b", "p", false).replacen(
            "\nbucket = ",
            &format!("\nstore = \"{store}\"\nbucket = "),
            1,
        );
        assert_eq!(
            parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pool)))
                .expect_err("another store")
                .to_string(),
            format!(
                "worker 'worker-0' storage.pools.data.store is {store:?}, which is no store this release knows: a bucket pool volume's store is \"s3\", an S3-compatible one (or is left out, which is the same), or \"gcs\", a zonal bucket of Google Cloud Storage"
            )
        );
    }
}

/// A volume that is not a bucket names no store: an NVMe over TCP volume's or a file's store is refused alike.
#[test]
fn a_store_on_a_volume_that_is_not_a_bucket_is_refused_in_words() {
    let namespace = "\n[worker.storage.target]\npaths = [\"10.0.0.10:4420\"]\nsubsystem = \"nqn.2024-08.example:block\"\nhost_nqn = \"nqn.2014-08.example:worker-0\"\nhost_id = \"00000000-0000-4000-8000-000000000002\"\n\n[worker.storage.pools.data]\nnguid = \"00000000-0000-4000-8000-0000000000aa\"\nstore = \"s3\"\n";
    let file = "\n[worker.storage.pools.data]\nfile = \"/var/lib/virtax/pool.img\"\nsize = \"64GiB\"\nstore = \"s3\"\n";
    for pools in [namespace, file] {
        assert_eq!(
            parsed(&format!("{CONTROL}{}", worker("worker-0", 2, pools)))
                .expect_err("a store on no bucket")
                .to_string(),
            "worker 'worker-0' storage.pools.data says store = \"s3\", which only a bucket pool volume says (store = \"s3\" or \"gcs\"): leave it out of a volume of an NVMe over TCP target or of a file"
        );
    }
}

/// A zonal bucket of Google Cloud Storage: its store, bucket, prefix and size, nothing else.
fn gcs(name: &str, bucket: &str, prefix: &str) -> String {
    format!(
        "\n[worker.storage.pools.{name}]\nstore = \"gcs\"\nbucket = \"{bucket}\"\nprefix = \"{prefix}\"\nsize = \"1TiB\"\n"
    )
}

/// An S3 volume's storage configuration stays byte for byte what it was before a gcs volume could be written.
#[test]
fn an_s3_volume_s_rendering_is_unchanged_by_the_gcs_store() {
    let spec = parsed(&format!(
        "{CONTROL}{}",
        worker("worker-0", 2, &bucket("data", "b", "cluster/data", true))
    ))
    .expect("an s3 volume");
    let storage = &rendered(&spec).workers[0].storage_toml;
    assert!(
        storage.contains(&format!(
            "[pools.data]\nendpoint = \"https://s3express-euc1-az1.eu-central-1.amazonaws.com\"\nbucket = \"b\"\nprefix = \"cluster/data\"\nregion = \"eu-central-1\"\nsize = 1099511627776\n\n[pools.data.key]\nid = \"AKIAEXAMPLE\"\nsecret = \"{SECRET}\"\n"
        )),
        "{storage}"
    );
}

/// A gcs volume is taken on a worker and said once in the cluster part, and each worker's configuration is given its
/// store, bucket, prefix and size.
#[test]
fn a_gcs_volume_is_taken_and_rendered_into_every_worker_s_storage_configuration() {
    let pools = gcs("data", "pool--europe-west4-a", "cluster-a/data");
    let spec = parsed(&format!(
        "{CONTROL}{}{}",
        worker("worker-0", 2, &pools),
        worker("worker-1", 3, &pools)
    ))
    .expect("a gcs volume needs no target, endpoint, region or key");
    for files in &rendered(&spec).workers {
        let storage: toml::Table = toml::from_str(&files.storage_toml).expect("storage.toml");
        let data = storage["pools"]["data"].as_table().expect("the pool");
        assert_eq!(data["store"].as_str(), Some("gcs"));
        assert_eq!(data["bucket"].as_str(), Some("pool--europe-west4-a"));
        assert_eq!(data["prefix"].as_str(), Some("cluster-a/data"));
        assert_eq!(data["size"].as_integer(), Some(1 << 40));
        assert!(
            !data.contains_key("endpoint")
                && !data.contains_key("region")
                && !data.contains_key("key")
        );
        assert!(!storage.contains_key("target"));
    }
    let shared = format!(
        "[cluster]\n[cluster.worker.storage.pools.data]\nstore = \"gcs\"\nbucket = \"b\"\nprefix = \"p\"\nsize = \"1TiB\"\n{CONTROL}{}{}",
        worker("worker-0", 2, ""),
        worker("worker-1", 3, "")
    );
    let spec = parsed(&shared).expect("a gcs volume in the cluster part");
    assert_eq!(rendered(&spec).workers.len(), 2);
}

/// A store that is neither "s3" nor "gcs" is refused, naming both and what leaving it out means.
#[test]
fn an_unknown_store_is_refused_naming_s3_and_gcs() {
    let expected = |store: &str| {
        format!(
            "worker 'worker-0' storage.pools.data.store is {store:?}, which is no store this release knows: a bucket pool volume's store is \"s3\", an S3-compatible one (or is left out, which is the same), or \"gcs\", a zonal bucket of Google Cloud Storage"
        )
    };
    let with_endpoint = bucket("data", "b", "p", false).replacen(
        "\nbucket = ",
        "\nstore = \"azure\"\nbucket = ",
        1,
    );
    let without_endpoint = gcs("data", "b", "p").replace("store = \"gcs\"", "store = \"GCS\"");
    for (pools, store) in [(with_endpoint, "azure"), (without_endpoint, "GCS")] {
        assert_eq!(
            parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools)))
                .expect_err("an unknown store")
                .to_string(),
            expected(store)
        );
    }
}

/// A gcs volume says nothing of an endpoint, a region or a key: each given is named.
#[test]
fn an_endpoint_a_region_or_a_key_on_a_gcs_volume_is_refused_naming_each() {
    let refused = |pools: String| {
        parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools)))
            .expect_err("refused")
            .to_string()
    };
    let prefix = "worker 'worker-0' storage.pools.data is a zonal bucket of Google Cloud Storage (store = \"gcs\"), which says nothing of an endpoint, a region or a key: each host is answered under its own service account; leave out ";
    let s3_shaped =
        bucket("data", "b", "p", true).replacen("\nbucket = ", "\nstore = \"gcs\"\nbucket = ", 1);
    assert_eq!(refused(s3_shaped), format!("{prefix}endpoint, region, key"));
    assert_eq!(
        refused(gcs("data", "b", "p") + "region = \"europe-west4\"\n"),
        format!("{prefix}region")
    );
    assert_eq!(
        refused(gcs("data", "b", "p") + "key = { id = \"i\", secret = \"s\" }\n"),
        format!("{prefix}key")
    );
}

/// Two gcs volumes on one bucket with the same or a nested prefix are refused as S3's are; a gcs bucket and an S3
/// bucket of the same name are two buckets.
#[test]
fn gcs_volumes_on_one_bucket_with_meeting_prefixes_are_refused_and_another_store_s_bucket_of_that_name_is_not()
 {
    let pools = format!(
        "{}{}",
        gcs("data", "b", "cluster/data"),
        gcs("more", "b", "cluster/data/more")
    );
    let said = parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools)))
        .expect_err("nested")
        .to_string();
    assert!(
        said.contains("name one bucket with one prefix under the other"),
        "{said}"
    );
    let pools = format!(
        "{}{}",
        gcs("data", "b", "cluster/data"),
        bucket("more", "b", "cluster/data", false)
    );
    assert!(
        parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools))).is_ok(),
        "two stores, two buckets"
    );
}

/// One pool name written as a gcs bucket on one worker and an S3 one on another is refused, naming the store.
#[test]
fn one_pool_name_gcs_on_one_worker_and_s3_on_another_is_refused() {
    let said = parsed(&format!(
        "{CONTROL}{}{}",
        worker("worker-0", 2, &gcs("data", "b", "p")),
        worker("worker-1", 3, &bucket("data", "b", "p", false))
    ))
    .expect_err("one name, two stores")
    .to_string();
    assert!(
        said.starts_with(
            "pool 'data' names store gcs on worker 'worker-0' and store s3 on worker 'worker-1'"
        ),
        "{said}"
    );
}

#[test]
fn the_dry_run_says_a_gcs_volume_s_store_bucket_and_prefix() {
    let spec = parsed(&format!(
        "{CONTROL}{}",
        worker("worker-0", 2, &gcs("data", "b", "cluster/data"))
    ))
    .expect("a gcs volume");
    assert_eq!(
        dry_run_buckets(&spec),
        ["  pool data: store = \"gcs\", bucket b, prefix cluster/data"]
    );
}

/// An S3 volume that says store = "s3" and lacks its endpoint or its region is told what it lacks, never that "s3"
/// is no store.
#[test]
fn an_s3_volume_naming_its_store_and_lacking_its_endpoint_or_region_is_told_what_it_lacks() {
    let named =
        bucket("data", "b", "p", false).replacen("\nbucket = ", "\nstore = \"s3\"\nbucket = ", 1);
    let said = |pools: String| {
        parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools)))
            .expect_err("lacking")
            .to_string()
    };
    let without = |key: &str| {
        named
            .lines()
            .filter(|line| !line.starts_with(&format!("{key} = ")))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(
        said(without("region")),
        "worker 'worker-0' storage.pools.data is a bucket of an S3-compatible store (store = \"s3\") and gives no region: an S3 volume names its endpoint, bucket, prefix, region and size"
    );
    assert_eq!(
        said(without("endpoint")),
        "worker 'worker-0' storage.pools.data is a bucket of an S3-compatible store (store = \"s3\") and gives no endpoint: an S3 volume names its endpoint, bucket, prefix, region and size"
    );
}

/// A gcs volume's prefix that begins with a slash or has two together is refused, naming the prefix and what it may
/// be, in the worker's part and in the cluster part alike; its trailing slashes are dropped, not refused, and an S3
/// volume's prefix is left as written.
#[test]
fn a_gcs_prefix_with_an_empty_part_is_refused_and_an_s3_one_is_not() {
    let may = "which would make a folder with an empty name: a zonal bucket's prefix (store = \"gcs\") is one or more names joined by single slashes, as \"cluster/data\", with no slash before it";
    let on_worker = |pools: String| parsed(&format!("{CONTROL}{}", worker("worker-0", 2, &pools)));
    for (prefix, what) in [
        ("/cluster/data", "begins with a slash"),
        ("//cluster/data/", "begins with a slash"),
        ("cluster//data", "has two slashes together"),
        ("cluster/data//more/", "has two slashes together"),
    ] {
        assert_eq!(
            on_worker(gcs("data", "b", prefix))
                .expect_err("an empty part")
                .to_string(),
            format!("worker 'worker-0' storage.pools.data.prefix {prefix:?} {what}, {may}")
        );
    }
    for kept in ["cluster/data", "cluster/data/", "cluster/data//"] {
        on_worker(gcs("data", "b", kept)).unwrap_or_else(|_| panic!("{kept:?} is taken"));
    }
    let shared = format!(
        "[cluster]\n[cluster.worker.storage.pools.data]\nstore = \"gcs\"\nbucket = \"b\"\nprefix = \"a//b\"\nsize = \"1TiB\"\n{CONTROL}{}",
        worker("worker-0", 2, "")
    );
    assert!(
        parsed(&shared)
            .expect_err("an empty part in the cluster part")
            .to_string()
            .contains("\"a//b\" has two slashes together"),
    );
    for written in ["/cluster/data", "cluster//data"] {
        on_worker(bucket("data", "b", written, true))
            .unwrap_or_else(|_| panic!("an S3 prefix {written:?} is as released"));
    }
}
