//! Images served by a registry of the test's own on 127.0.0.1, so that an
//! image can be made as bad as a registry may serve it.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::*;

/// An address of this host's own that is not loopback: where a registry the
/// cluster keeps a credential for may be, as staging's is on a node.
pub(crate) fn host_address() -> std::net::IpAddr {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").expect("a socket");
    socket.connect("192.0.2.1:9").expect("a route");
    let address = socket.local_addr().expect("an address").ip();
    assert!(!address.is_loopback(), "{address}");
    address
}

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    }
}

/// A tar of one file, `hello`, holding `content`.
fn a_tar_of(content: &[u8]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, "hello", content)
        .expect("a file");
    tar.into_inner().expect("a tar")
}

pub(crate) fn a_tar() -> Vec<u8> {
    a_tar_of(b"hi")
}

/// A layer of `entries`, each a name and what it holds: a directory when
/// the name ends with "/", else a file.
pub(crate) fn a_tar_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (name, content) in entries {
        let mut header = tar::Header::new_gnu();
        if name.ends_with('/') {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
        } else {
            header.set_mode(0o644);
            header.set_size(content.len() as u64);
        }
        header.set_cksum();
        tar.append_data(&mut header, name, *content)
            .expect("an entry");
    }
    tar.into_inner().expect("a tar")
}

/// An image whose base has /app with a file in it, whose next layer removes
/// /app, and whose last makes it again with another file, as `RUN rm -rf
/// /app` and `COPY . /app` do.
pub(crate) fn an_app_removed_and_made_again() -> (ImageName, ImageDigest) {
    served(
        serde_json::json!({ "config": { "Cmd": ["/app/run"] } }),
        vec![
            Layer::tar(a_tar_with(&[
                ("app/", b""),
                ("app/old.conf", b"old"),
                ("etc/", b""),
                ("etc/kept", b"kept"),
            ])),
            Layer::tar(a_tar_with(&[(".wh.app", b"")])),
            Layer::tar(a_tar_with(&[("app/", b""), ("app/new.conf", b"new")])),
        ],
    )
}

/// One layer as the manifest names it: its bytes, their media type, and the
/// diff id the config gives it.
#[derive(Clone)]
pub(crate) struct Layer {
    bytes: Vec<u8>,
    media_type: &'static str,
    diff_id: String,
}

impl Layer {
    pub(crate) fn tar(bytes: Vec<u8>) -> Self {
        let diff_id = sha256(&bytes);
        Self {
            bytes,
            media_type: "application/vnd.oci.image.layer.v1.tar",
            diff_id,
        }
    }
}

/// An image manifest of `layers` and the config `config` for `architecture`
/// (its `rootfs` is added to it): the manifest, its digest, and the blobs it
/// names.
fn manifest_of(
    config: serde_json::Value,
    layers: Vec<Layer>,
    architecture: &str,
) -> (Vec<u8>, String, Vec<Blob>) {
    let mut config = config;
    config["architecture"] = architecture.into();
    config["os"] = "linux".into();
    config["rootfs"] = serde_json::json!({
        "type": "layers",
        "diff_ids": layers.iter().map(|layer| layer.diff_id.clone()).collect::<Vec<_>>(),
    });
    let config = serde_json::to_vec(&config).expect("a config");
    let manifest = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": 2,
        "mediaType": MANIFEST,
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": sha256(&config),
            "size": config.len(),
        },
        "layers": layers.iter().map(|layer| serde_json::json!({
            "mediaType": layer.media_type,
            "digest": sha256(&layer.bytes),
            "size": layer.bytes.len(),
        })).collect::<Vec<_>>(),
    }))
    .expect("a manifest");
    let digest = sha256(&manifest);
    let mut blobs: Vec<Blob> = vec![(sha256(&config), config)];
    blobs.extend(
        layers
            .into_iter()
            .map(|layer| (sha256(&layer.bytes), layer.bytes)),
    );
    (manifest, digest, blobs)
}

/// A blob a registry serves: its digest and its bytes.
type Blob = (String, Vec<u8>);

const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const INDEX: &str = "application/vnd.oci.image.index.v1+json";

/// Serves on a registry of the test's own, as `test/image`, the manifests
/// `manifests` (each with its media type) by their digests and the first of
/// them as the tag `latest`, and the blobs `blobs`: the image's name.
fn serve(
    manifests: Vec<(String, &'static str, Vec<u8>)>,
    blobs: Vec<(String, Vec<u8>)>,
) -> ImageName {
    serve_answering(manifests, blobs, |_| None)
}

/// What a registry answers, in its place, to a request for a manifest: its
/// status and its body.
type Answer = Option<(&'static str, Vec<u8>)>;

/// A registry's body for `code`, as the distribution spec words its errors.
fn errors(code: &str, message: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "errors": [{ "code": code, "message": message }],
    }))
    .expect("errors")
}

/// As [`serve`], answering a request for a manifest (its tag or digest
/// given) with what `answering` gives, if it gives an answer, in place of the
/// manifest; a tag other than `latest` is answered as one the registry does
/// not have.
fn serve_answering(
    manifests: Vec<(String, &'static str, Vec<u8>)>,
    blobs: Vec<(String, Vec<u8>)>,
    answering: impl Fn(&str) -> Answer + Send + Sync + 'static,
) -> ImageName {
    serve_with(manifests, blobs, answering, Serving::default())
}

/// How a registry of the test's own serves, beyond what it serves.
#[derive(Clone, Default)]
struct Serving {
    /// Each request for a manifest it was asked, as its method and the tag
    /// or digest asked.
    heard: Arc<std::sync::Mutex<Vec<String>>>,
    /// The Retry-After it says with an answer given in a manifest's place.
    retry_after: Option<&'static str>,
    /// Whether a HEAD's answer leaves out the manifest's digest.
    head_without_digest: bool,
    /// A blob sent as [`Cut`] says.
    cut: Option<Cut>,
}

/// A blob sent with `framing`, and its body ended half way, the connection
/// closed, the first `times` it is asked.
#[derive(Clone)]
pub(crate) struct Cut {
    blob: String,
    framing: Framing,
    times: Arc<std::sync::atomic::AtomicUsize>,
}

/// How a registry says where a blob's body ends.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Framing {
    /// By its Content-Length.
    Length,
    /// By its chunks, with no Content-Length.
    Chunked,
    /// By closing the connection, with neither.
    Closing,
}

impl Framing {
    pub(crate) const ALL: [Self; 3] = [Self::Length, Self::Chunked, Self::Closing];
}

impl Serving {
    fn heard(&self) -> Vec<String> {
        self.heard.lock().expect("heard").clone()
    }
}

/// As [`serve_answering`], serving as `serving` says.
fn serve_with(
    manifests: Vec<(String, &'static str, Vec<u8>)>,
    blobs: Vec<(String, Vec<u8>)>,
    answering: impl Fn(&str) -> Answer + Send + Sync + 'static,
    serving: Serving,
) -> ImageName {
    let listener = TcpListener::bind((host_address(), 0)).expect("a port");
    let address = listener.local_addr().expect("an address");
    std::thread::spawn(move || {
        let (manifests, blobs, answering) =
            (Arc::new(manifests), Arc::new(blobs), Arc::new(answering));
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (manifests, blobs, answering, serving) = (
                Arc::clone(&manifests),
                Arc::clone(&blobs),
                Arc::clone(&answering),
                serving.clone(),
            );
            // A connection of its own for each, so that a client's TLS hello,
            // tried first, waits on no other request.
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(1) => request.push(byte[0]),
                        _ => break,
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let mut words = request.split_whitespace();
                let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
                let not_found = (
                    "404 Not Found",
                    "application/json",
                    b"{}".to_vec(),
                    String::new(),
                );
                let mut said = String::new();
                let (status, kind, body, digest): (&str, &str, Vec<u8>, String) = if path == "/v2/"
                {
                    ("200 OK", "application/json", b"{}".to_vec(), String::new())
                } else if let Some(asked) = path.strip_prefix("/v2/test/image/manifests/") {
                    serving
                        .heard
                        .lock()
                        .expect("heard")
                        .push(format!("{method} {asked}"));
                    let found = if asked.starts_with("sha256:") {
                        manifests.iter().find(|(digest, _, _)| digest == asked)
                    } else if asked == "latest" {
                        manifests.first()
                    } else {
                        None
                    };
                    match (answering(asked), found) {
                        (Some((status, body)), _) => {
                            if let Some(after) = serving.retry_after {
                                said = format!("Retry-After: {after}\r\n");
                            }
                            (status, "application/json", body, String::new())
                        }
                        (None, Some((digest, kind, bytes))) => {
                            ("200 OK", *kind, bytes.clone(), digest.clone())
                        }
                        (None, None) => (
                            "404 Not Found",
                            "application/json",
                            errors("MANIFEST_UNKNOWN", "manifest unknown"),
                            String::new(),
                        ),
                    }
                } else if let Some(asked) = path.strip_prefix("/v2/test/image/blobs/") {
                    match blobs.iter().find(|(digest, _)| digest == asked) {
                        Some((digest, bytes)) => (
                            "200 OK",
                            "application/octet-stream",
                            bytes.clone(),
                            digest.clone(),
                        ),
                        None => not_found,
                    }
                } else {
                    not_found
                };
                if method == "HEAD" && serving.head_without_digest {
                    said.push_str("X-No-Digest: 1\r\n");
                } else {
                    said.push_str(&format!("Docker-Content-Digest: {digest}\r\n"));
                }
                let cut = serving.cut.as_ref().filter(|cut| {
                    path.strip_prefix("/v2/test/image/blobs/") == Some(cut.blob.as_str())
                });
                let framing = cut.map_or(Framing::Length, |cut| cut.framing);
                let half = cut.is_some_and(|cut| {
                    cut.times
                        .try_update(
                            std::sync::atomic::Ordering::SeqCst,
                            std::sync::atomic::Ordering::SeqCst,
                            |left| left.checked_sub(1),
                        )
                        .is_ok()
                });
                let length = match framing {
                    Framing::Length => format!("Content-Length: {}\r\n", body.len()),
                    Framing::Chunked => String::from("Transfer-Encoding: chunked\r\n"),
                    Framing::Closing => String::new(),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{length}{said}Connection: close\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes());
                if method != "HEAD" {
                    let sent = if half {
                        &body[..body.len() / 2]
                    } else {
                        &body[..]
                    };
                    let _ = match framing {
                        Framing::Chunked => {
                            let _ = stream.write_all(format!("{:x}\r\n", body.len()).as_bytes());
                            let _ = stream.write_all(sent);
                            match half {
                                true => Ok(()),
                                false => stream.write_all(b"\r\n0\r\n\r\n"),
                            }
                        }
                        Framing::Length | Framing::Closing => stream.write_all(sent),
                    };
                }
            });
        }
    });
    ImageName::new(format!("{address}/test/image:latest"))
}

/// Serves an image of one manifest, of `layers` and the config `config`
/// (which its `rootfs` is added to), for this host's architecture: the
/// image's name and its manifest's digest.
pub(crate) fn served(config: serde_json::Value, layers: Vec<Layer>) -> (ImageName, ImageDigest) {
    served_for(config, layers, architecture())
}

/// As [`served`], for `architecture` as OCI names it.
fn served_for(
    config: serde_json::Value,
    layers: Vec<Layer>,
    architecture: &str,
) -> (ImageName, ImageDigest) {
    let (manifest, digest, blobs) = manifest_of(config, layers, architecture);
    let image = serve(vec![(digest.clone(), MANIFEST, manifest)], blobs);
    (image, ImageDigest::new(digest))
}

/// As [`served`], from a registry that answers the first `busy` requests
/// for the manifest with `answer` in its place.
pub(crate) fn served_busy(
    layers: Vec<Layer>,
    busy: usize,
    answer: (&'static str, Vec<u8>),
) -> (ImageName, ImageDigest) {
    let (manifest, digest, blobs) = manifest_of(a_config(), layers, architecture());
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let image = serve_answering(
        vec![(digest.clone(), MANIFEST, manifest)],
        blobs,
        move |_| {
            (asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < busy).then(|| answer.clone())
        },
    );
    (image, ImageDigest::new(digest))
}

/// As [`served`], from a registry that sends the blob of `layers[cut]` with
/// `framing` and ends its body half way the first `times` it is asked.
pub(crate) fn served_cut(
    layers: Vec<Layer>,
    cut: usize,
    framing: Framing,
    times: usize,
) -> (ImageName, ImageDigest) {
    let blob = sha256(&layers[cut].bytes);
    let (manifest, digest, blobs) = manifest_of(a_config(), layers, architecture());
    let image = serve_with(
        vec![(digest.clone(), MANIFEST, manifest)],
        blobs,
        |_| None,
        Serving {
            cut: Some(Cut {
                blob,
                framing,
                times: Arc::new(times.into()),
            }),
            ..Serving::default()
        },
    );
    (image, ImageDigest::new(digest))
}

/// As [`served_cut`], of one layer, never cut, whose manifest gives it
/// `more` bytes than its blob holds.
fn served_claiming_more(layer: Layer, more: usize, framing: Framing) -> (ImageName, ImageDigest) {
    let (manifest, _, blobs) = manifest_of(a_config(), vec![layer], architecture());
    let mut manifest: serde_json::Value = serde_json::from_slice(&manifest).expect("a manifest");
    let size = manifest["layers"][0]["size"].as_u64().expect("a size");
    manifest["layers"][0]["size"] = (size + more as u64).into();
    let manifest = serde_json::to_vec(&manifest).expect("a manifest");
    let digest = sha256(&manifest);
    let blob = blobs[1].0.clone();
    let image = serve_with(
        vec![(digest.clone(), MANIFEST, manifest)],
        blobs,
        |_| None,
        Serving {
            cut: Some(Cut {
                blob,
                framing,
                times: Arc::new(0.into()),
            }),
            ..Serving::default()
        },
    );
    (image, ImageDigest::new(digest))
}

/// Bytes that do not compress: `length` of them.
fn noise(length: usize) -> Vec<u8> {
    (0..length as u64)
        .map(|at| (at.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u8)
        .collect()
}

/// A layer of one file of 256 KiB, as a tar.
pub(crate) fn a_big_layer() -> Layer {
    Layer::tar(a_tar_of(&noise(256 << 10)))
}

/// `tar`, gzipped, as a layer of the tar's diff id.
fn gzipped(tar: &[u8]) -> Layer {
    let mut zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    zipped.write_all(tar).expect("gzipped");
    Layer {
        diff_id: sha256(tar),
        bytes: zipped.finish().expect("gzipped"),
        media_type: "application/vnd.oci.image.layer.v1.tar+gzip",
    }
}

/// A registry's too-many-requests, as Docker Hub words it.
pub(crate) fn too_many_requests() -> (&'static str, Vec<u8>) {
    (
        "429 Too Many Requests",
        errors(
            "TOOMANYREQUESTS",
            "You have reached your unauthenticated pull rate limit.",
        ),
    )
}

/// Serves an index of one variant for each of `architectures`, each of one
/// file `hello` that holds the variant's architecture: the image's name and
/// each variant's manifest digest, in the order given.
fn served_index(architectures: &[&str]) -> (ImageName, Vec<ImageDigest>) {
    served_index_answering(architectures, |_| None)
}

/// As [`served_index`], answering a request for a manifest as
/// [`serve_answering`] does.
fn served_index_answering(
    architectures: &[&str],
    answering: impl Fn(&str) -> Answer + Send + Sync + 'static,
) -> (ImageName, Vec<ImageDigest>) {
    let (image, _, digests) = served_index_with(architectures, answering, Serving::default());
    (image, digests)
}

/// As [`served_index_answering`], serving as `serving` says: the image's
/// name, the index's digest and each variant's.
fn served_index_with(
    architectures: &[&str],
    answering: impl Fn(&str) -> Answer + Send + Sync + 'static,
    serving: Serving,
) -> (ImageName, ImageDigest, Vec<ImageDigest>) {
    let mut manifests = Vec::new();
    let mut blobs = Vec::new();
    let mut children = Vec::new();
    for architecture in architectures {
        let (manifest, digest, more) = manifest_of(
            a_config(),
            vec![Layer::tar(a_tar_of(architecture.as_bytes()))],
            architecture,
        );
        children.push(serde_json::json!({
            "mediaType": MANIFEST,
            "digest": digest,
            "size": manifest.len(),
            "platform": { "os": "linux", "architecture": architecture },
        }));
        manifests.push((digest, MANIFEST, manifest));
        blobs.extend(more);
    }
    let index = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": 2,
        "mediaType": INDEX,
        "manifests": children,
    }))
    .expect("an index");
    let digests = manifests
        .iter()
        .map(|(digest, _, _)| ImageDigest::new(digest.clone()))
        .collect();
    let named = ImageDigest::new(sha256(&index));
    manifests.insert(0, (named.as_str().to_owned(), INDEX, index));
    (
        serve_with(manifests, blobs, answering, serving),
        named,
        digests,
    )
}

/// The registry of `image`, served here, as one the cluster keeps a
/// credential for.
pub(crate) fn known(image: &ImageName) -> Reach {
    let (registry, _) = image.as_str().split_once('/').expect("a registry");
    Reach::Public(Public::new([registry.to_owned()], []))
}

fn a_config() -> serde_json::Value {
    serde_json::json!({ "config": { "Cmd": ["/hello"] } })
}

fn converted(image: &ImageName, digest: &ImageDigest) -> Result<Converted, ImageError> {
    let mut disk = super::tests::Memory(Vec::new());
    convert(
        image,
        digest,
        None,
        &known(image),
        &std::env::temp_dir(),
        &mut disk,
    )
}

#[test]
fn an_image_served_whole_is_converted_with_what_it_says_to_run() {
    let (image, digest) = served(a_config(), vec![Layer::tar(a_tar())]);
    let converted = converted(&image, &digest).expect("the image converts");
    assert_eq!(converted.says.args, ["/hello"]);
}

#[test]
fn a_layer_that_claims_gzip_and_is_not_gzip_is_no_such_image_even_with_its_right_digest() {
    let mut bytes = vec![0x1f, 0x8b];
    bytes.extend(std::iter::repeat_n(0xa5, 4096));
    let layer = Layer {
        diff_id: sha256(&a_tar()),
        bytes,
        media_type: "application/vnd.oci.image.layer.v1.tar+gzip",
    };
    let (image, digest) = served(a_config(), vec![layer]);
    let failed = converted(&image, &digest);
    assert!(
        matches!(&failed, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains("layer 0 is not the tar it claims to be")),
        "{failed:?}"
    );
}

#[test]
fn a_layer_that_unpacks_to_other_files_than_its_diff_id_names_is_no_such_image() {
    let mut layer = Layer::tar(a_tar());
    layer.diff_id = sha256(b"another tar");
    let (image, digest) = served(a_config(), vec![layer]);
    let failed = converted(&image, &digest);
    assert!(
        matches!(&failed, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains("not to the diff id its config names")),
        "{failed:?}"
    );
}

#[test]
fn a_layer_whose_tar_stops_inside_a_file_is_no_such_image_even_with_its_right_digests() {
    let mut tar = a_tar_of(&[7; 4096]);
    tar.truncate(512 + 1000);
    let (image, digest) = served(a_config(), vec![Layer::tar(tar)]);
    let failed = converted(&image, &digest);
    assert!(
        matches!(&failed, Err(ImageError::NoSuchImage { .. })),
        "{failed:?}"
    );
}

#[test]
fn a_layer_whose_download_is_cut_half_way_is_busy_and_converts_when_asked_again() {
    for framing in Framing::ALL {
        for (kind, layer) in [
            ("tar", a_big_layer()),
            ("gzip", gzipped(&a_tar_of(&noise(256 << 10)))),
        ] {
            let (image, digest) = served_cut(vec![Layer::tar(a_tar()), layer], 1, framing, 1);
            let failed = converted(&image, &digest);
            assert!(
                matches!(&failed, Err(ImageError::Busy { reason, retry_after: None, .. }) if reason.contains("layer's bytes stopped after")),
                "{framing:?} {kind}: {failed:?}"
            );
            let converted = converted(&image, &digest)
                .unwrap_or_else(|error| panic!("{framing:?} {kind}: {error}"));
            assert_eq!(converted.says.args, ["/hello"], "{framing:?} {kind}");
        }
    }
}

#[test]
fn a_blob_shorter_than_its_manifest_says_sent_whole_by_its_length_or_chunks_is_no_such_image() {
    for framing in [Framing::Length, Framing::Chunked] {
        let (image, digest) = served_claiming_more(a_big_layer(), 4096, framing);
        let failed = converted(&image, &digest);
        assert!(
            matches!(&failed, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains("not of the digest or size it was asked for")),
            "{framing:?}: {failed:?}"
        );
    }
    // An answer with neither ends only as its connection closes: so short a
    // blob cannot be told from a cut, and is asked again.
    let (image, digest) = served_claiming_more(a_big_layer(), 4096, Framing::Closing);
    let failed = converted(&image, &digest);
    assert!(
        matches!(&failed, Err(ImageError::Busy { reason, .. }) if reason.contains("layer's bytes stopped after")),
        "{failed:?}"
    );
}

#[test]
fn a_layer_the_registry_sends_to_a_store_is_busy_when_cut_there_and_no_such_image_when_it_ends_short()
 {
    for (store, busy) in [(Store::Cuts, true), (Store::EndsShort, false)] {
        let (image, digest) = served_redirecting(a_store(store));
        let failed = convert(
            &image,
            &digest,
            None,
            &Reach::Operator,
            &std::env::temp_dir(),
            &mut super::tests::Memory(Vec::new()),
        );
        match busy {
            true => assert!(
                matches!(&failed, Err(ImageError::Busy { reason, .. }) if reason.contains("layer's bytes stopped after")),
                "{store:?}: {failed:?}"
            ),
            false => assert!(
                matches!(&failed, Err(ImageError::NoSuchImage { .. })),
                "{store:?}: {failed:?}"
            ),
        }
    }
}

#[test]
fn a_gzip_layer_sent_whole_that_stops_short_is_no_such_image_even_with_its_right_digest() {
    let tar = a_tar_of(&noise(256 << 10));
    let mut layer = gzipped(&tar);
    layer.bytes.truncate(layer.bytes.len() / 2);
    for framing in Framing::ALL {
        let (image, digest) =
            served_cut(vec![Layer::tar(tar.clone()), layer.clone()], 1, framing, 0);
        let failed = converted(&image, &digest);
        assert!(
            matches!(&failed, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains("unexpected EOF")),
            "{framing:?}: {failed:?}"
        );
    }
}

#[test]
fn a_layer_that_claims_gzip_and_is_not_gzip_is_not_unpacked_either() {
    let mut bytes = vec![0x1f, 0x8b];
    bytes.extend(std::iter::repeat_n(0xa5, 4096));
    let layer = Layer {
        diff_id: sha256(&a_tar()),
        bytes,
        media_type: "application/vnd.oci.image.layer.v1.tar+gzip",
    };
    let (image, digest) = served(a_config(), vec![layer]);
    let directory = tempfile::tempdir().expect("a temporary directory");
    let failed = unpack(
        &image,
        &digest,
        None,
        &known(&image),
        &directory.path().join("files"),
    );
    assert!(failed.is_err(), "{failed:?}");
}

#[test]
fn an_image_s_stop_signal_comes_as_its_config_names_it_for_the_api_to_judge() {
    let config =
        |signal: &str| serde_json::json!({ "config": { "Cmd": ["/hello"], "StopSignal": signal } });
    let stops = |signal: &str| {
        let (image, digest) = served(config(signal), vec![Layer::tar(a_tar())]);
        converted(&image, &digest)
            .expect("the image converts")
            .says
            .stop_signal
    };
    assert_eq!(stops("SIGNOTAREAL").as_deref(), Some("NOTAREAL"));
    assert_eq!(stops("15").as_deref(), Some("TERM"));
}

fn hello_of(image: &ImageName, digest: &ImageDigest, architecture: Architecture) -> String {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let into = directory.path().join("files");
    unpack_for(image, digest, None, &known(image), architecture, &into)
        .expect("the variant unpacks");
    std::fs::read_to_string(into.join("hello")).expect("its file")
}

#[test]
fn an_index_gives_each_architecture_its_own_variant_and_either_is_made_on_any_host() {
    let (image, digests) = served_index(&["amd64", "arm64"]);
    let reach = known(&image);
    for (architecture, digest, word) in [
        (Architecture::X86_64, &digests[0], "amd64"),
        (Architecture::Arm64, &digests[1], "arm64"),
    ] {
        assert_eq!(
            &resolve_for(&image, None, &reach, architecture).expect("the variant resolves"),
            digest
        );
        assert_eq!(hello_of(&image, digest, architecture), word);
    }
    let mut disk = super::tests::Memory(Vec::new());
    convert_for(
        &image,
        &digests[1],
        None,
        &reach,
        Architecture::Arm64,
        &std::env::temp_dir(),
        &mut disk,
    )
    .expect("a disk of arm64's variant is made, whatever this host is");
}

#[test]
fn an_image_of_one_manifest_for_another_architecture_is_refused_in_the_specs_words() {
    for (built, asked, other) in [
        ("arm64", Architecture::X86_64, "amd64"),
        ("amd64", Architecture::Arm64, "arm64"),
    ] {
        let (image, digest) = served_for(a_config(), vec![Layer::tar(a_tar())], built);
        let words = format!("is for linux/{built}, and the disk was asked for linux/{other}");
        // Found when it is fetched for the disk, as for its files.
        let refused = match asked {
            Architecture::X86_64 => {
                let directory = tempfile::tempdir().expect("a temporary directory");
                unpack_for(
                    &image,
                    &digest,
                    None,
                    &known(&image),
                    asked,
                    &directory.path().join("f"),
                )
                .map(|_| ())
                .map_err(|error| match error {
                    UnpackError::NoSuchImage { image, reason } => {
                        ImageError::NoSuchImage { image, reason }
                    }
                    other => panic!("{other:?}"),
                })
            }
            Architecture::Arm64 => {
                let mut disk = super::tests::Memory(Vec::new());
                convert_for(
                    &image,
                    &digest,
                    None,
                    &known(&image),
                    asked,
                    &std::env::temp_dir(),
                    &mut disk,
                )
                .map(|_| ())
            }
        };
        assert!(
            matches!(&refused, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains(&words)),
            "{refused:?}"
        );
    }
}

#[test]
fn an_index_without_the_variant_asked_says_the_variants_it_has() {
    let (image, _) = served_index(&["amd64"]);
    let resolved = resolve_for(&image, None, &known(&image), Architecture::Arm64);
    assert!(
        matches!(&resolved, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains("has no variant for linux/arm64; it has linux/amd64")),
        "{resolved:?}"
    );
}

#[test]
fn a_registry_that_answers_too_many_requests_with_no_body_is_busy_not_no_such_image() {
    let (image, digest) = served_busy(
        vec![Layer::tar(a_tar())],
        1,
        ("429 Too Many Requests", Vec::new()),
    );
    let resolved = resolve_for(&image, None, &known(&image), Architecture::of_this_host());
    assert!(
        matches!(&resolved, Err(ImageError::Busy { reason, .. }) if reason.contains("429")),
        "{resolved:?}"
    );
    let resolved = resolve_for(&image, None, &known(&image), Architecture::of_this_host());
    assert_eq!(resolved.expect("the registry serves once it can"), digest);
}

#[test]
fn a_guest_service_s_files_from_a_busy_registry_or_a_cut_layer_are_said_busy_and_unpacked_when_asked_again()
 {
    let (image, digest) = served_busy(vec![Layer::tar(a_tar())], 1, too_many_requests());
    let directory = tempfile::tempdir().expect("a temporary directory");
    let into = directory.path().join("files");
    let failed = unpack(&image, &digest, None, &Reach::Operator, &into);
    assert!(
        matches!(&failed, Err(UnpackError::Busy { reason, .. }) if reason.contains("429 Too Many Requests")),
        "{failed:?}"
    );
    assert!(
        failed.is_err_and(|error| error.to_string().starts_with("the registry of ")),
        "said as busy, not as no such image"
    );
    let unpacked = unpack(&image, &digest, None, &Reach::Operator, &into)
        .expect("the files are unpacked once the registry serves");
    assert_eq!(unpacked.says.args, ["/hello"]);
    assert_eq!(std::fs::read(into.join("hello")).expect("its file"), b"hi");

    let (image, digest) = served_cut(vec![a_big_layer()], 0, Framing::Length, 1);
    let into = directory.path().join("cut");
    let failed = unpack(&image, &digest, None, &Reach::Operator, &into);
    assert!(
        matches!(&failed, Err(UnpackError::Busy { reason, .. }) if reason.contains("layer's bytes stopped after")),
        "{failed:?}"
    );
    let unpacked = unpack(&image, &digest, None, &Reach::Operator, &into)
        .expect("the files are unpacked once the layer comes whole");
    assert_eq!(unpacked.says.args, ["/hello"]);
}

#[test]
fn a_registry_s_errors_of_its_own_are_busy_by_their_codes_and_status() {
    for (answer, words) in [
        (
            too_many_requests(),
            "429 Too Many Requests: TOOMANYREQUESTS",
        ),
        (
            ("503 Service Unavailable", Vec::new()),
            "503 Service Unavailable",
        ),
        (
            ("502 Bad Gateway", b"<html>bad gateway</html>".to_vec()),
            "502 Bad Gateway",
        ),
    ] {
        let status = answer.0;
        let (image, digest) = served_busy(vec![Layer::tar(a_tar())], usize::MAX, answer);
        let resolved = resolve_for(&image, None, &known(&image), Architecture::of_this_host());
        assert!(
            matches!(&resolved, Err(ImageError::Busy { reason, .. }) if reason.contains(words) && !reason.contains("You have reached") && !reason.contains("<html>")),
            "{status}: {resolved:?}"
        );
        if status.starts_with("503") {
            let converted = converted(&image, &digest);
            assert!(
                matches!(&converted, Err(ImageError::Busy { reason, .. }) if reason.contains(words)),
                "{status}: {converted:?}"
            );
        }
    }
}

#[test]
fn a_registry_without_the_tag_is_no_such_image_in_its_words() {
    let (image, _) = served(a_config(), vec![Layer::tar(a_tar())]);
    let missing = ImageName::new(image.as_str().replace(":latest", ":missing"));
    let resolved = resolve_for(
        &missing,
        None,
        &known(&missing),
        Architecture::of_this_host(),
    );
    assert!(
        matches!(&resolved, Err(ImageError::NoSuchImage { reason, .. }) if reason.contains("MANIFEST_UNKNOWN")),
        "{resolved:?}"
    );
}

#[test]
fn a_busy_registry_s_index_is_not_said_to_lack_the_variant_it_has() {
    let (image, _) = served_index_answering(&["amd64", "arm64"], |asked| {
        asked
            .starts_with("sha256:")
            .then(|| ("503 Service Unavailable", Vec::new()))
    });
    let resolved = resolve_for(&image, None, &known(&image), Architecture::Arm64);
    assert!(
        matches!(&resolved, Err(ImageError::Busy { reason, .. }) if !reason.contains("has no variant")),
        "{resolved:?}"
    );
}

/// What a store, to which a registry sends the fetch of a layer, does with it.
#[derive(Clone, Copy, Debug)]
enum Store {
    /// Answers nothing, for longer than the fetch waits.
    Stalls,
    /// Sends less of the body than its length.
    Cuts,
    /// Sends a body of 100 bytes whole, by its length: less than the
    /// manifest gives the layer.
    EndsShort,
    /// Is not listening.
    Refuses,
    /// Answers 403 with S3's error, which repeats the request's signature.
    Forbids,
}

/// A presigned URL's query, as a registry's redirect to its store carries it.
const PRESIGNED: &str = "?X-Amz-Credential=CREDSECRET&X-Amz-Signature=SIGSECRET";

/// A store of the test's own that does as `store` says: the presigned URL of
/// a blob on it.
fn a_store(store: Store) -> String {
    let listener = TcpListener::bind((host_address(), 0)).expect("a port");
    // A store's own path, in distribution's layout for S3, GCS and Azure
    // where it ends short: it holds "/blobs/" too.
    let path = match store {
        Store::EndsShort => "/docker/registry/v2/blobs/sha256/ab/abcd/data",
        _ => "/bucket/blob",
    };
    let url = format!(
        "http://{}{path}{PRESIGNED}",
        listener.local_addr().expect("an address")
    );
    if let Store::Refuses = store {
        return url;
    }
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(1) => request.push(byte[0]),
                        _ => return,
                    }
                }
                match store {
                    Store::Stalls => std::thread::sleep(std::time::Duration::from_secs(4)),
                    Store::Cuts => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.write_all(&[0u8; 100]);
                    }
                    Store::EndsShort => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.write_all(&[0u8; 100]);
                    }
                    Store::Forbids => {
                        let body = "<?xml version=\"1.0\"?><Error><Code>SignatureDoesNotMatch</Code><Message>no</Message><SignatureProvided>SIGSECRET</SignatureProvided><CanonicalRequest>GET\n/bucket/blob\nX-Amz-Credential=CREDSECRET&amp;X-Amz-Signature=SIGSECRET</CanonicalRequest></Error>";
                        let _ = stream.write_all(
                            format!(
                                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        );
                    }
                    Store::Refuses => {}
                }
            });
        }
    });
    url
}

/// Serves an image whose layer the registry sends, by a 307, to `location`:
/// the image's name and its manifest's digest.
fn served_redirecting(location: String) -> (ImageName, ImageDigest) {
    let (manifest, digest, blobs) =
        manifest_of(a_config(), vec![Layer::tar(a_tar())], architecture());
    let layer = blobs[1].0.clone();
    let listener = TcpListener::bind((host_address(), 0)).expect("a port");
    let address = listener.local_addr().expect("an address");
    let (manifest, digest_served) = (Arc::new(manifest), digest.clone());
    let (blobs, location) = (Arc::new(blobs), Arc::new(location));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (manifest, digest, blobs, location, layer) = (
                Arc::clone(&manifest),
                digest_served.clone(),
                Arc::clone(&blobs),
                Arc::clone(&location),
                layer.clone(),
            );
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(1) => request.push(byte[0]),
                        _ => return,
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let mut words = request.split_whitespace();
                let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
                let (head, body): (String, Vec<u8>) = if path == "/v2/" {
                    (
                        "200 OK\r\nContent-Type: application/json".to_owned(),
                        b"{}".to_vec(),
                    )
                } else if path.starts_with("/v2/test/image/manifests/") {
                    (
                        format!(
                            "200 OK\r\nContent-Type: {MANIFEST}\r\nDocker-Content-Digest: {digest}"
                        ),
                        manifest.to_vec(),
                    )
                } else if path == format!("/v2/test/image/blobs/{layer}") {
                    (
                        format!("307 Temporary Redirect\r\nLocation: {location}"),
                        Vec::new(),
                    )
                } else if let Some((_, bytes)) = path
                    .strip_prefix("/v2/test/image/blobs/")
                    .and_then(|asked| blobs.iter().find(|(digest, _)| digest == asked))
                {
                    (
                        "200 OK\r\nContent-Type: application/octet-stream".to_owned(),
                        bytes.clone(),
                    )
                } else {
                    (
                        "404 Not Found\r\nContent-Type: application/json".to_owned(),
                        b"{}".to_vec(),
                    )
                };
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                );
                if method != "HEAD" {
                    let _ = stream.write_all(&body);
                }
            });
        }
    });
    (
        ImageName::new(format!("{address}/test/image:latest")),
        ImageDigest::new(digest),
    )
}

#[test]
fn a_layer_the_registry_sends_to_a_presigned_url_fails_in_words_without_its_signature() {
    let stall = std::time::Duration::from_secs(1);
    for store in [
        Store::Stalls,
        Store::Cuts,
        Store::EndsShort,
        Store::Refuses,
        Store::Forbids,
    ] {
        let (image, digest) = served_redirecting(a_store(store));
        let reach = Reach::Operator.told();
        for (road, outcome) in [
            (
                "a disk",
                go::from_image(
                    image.as_str(),
                    digest.as_str(),
                    None,
                    &reach,
                    Architecture::of_this_host(),
                    &std::env::temp_dir(),
                    go::Bounds {
                        stall,
                        unpacked: go::Unpacked::Whole,
                    },
                    &mut super::tests::Memory(Vec::new()),
                ),
            ),
            (
                "files",
                go::files(
                    image.as_str(),
                    digest.as_str(),
                    None,
                    &reach,
                    Architecture::of_this_host(),
                    &std::env::temp_dir(),
                    stall,
                    &mut super::tests::Memory(Vec::new()),
                ),
            ),
        ] {
            let reason = match outcome {
                go::Outcome::Unusable(reason) | go::Outcome::Busy(reason) => reason,
                go::Outcome::Done { .. } | go::Outcome::Refused(_) => {
                    panic!("{store:?}, {road}: the fetch did not fail")
                }
            };
            assert!(!reason.contains("SECRET"), "{store:?}, {road}: {reason}");
        }
    }
}

#[test]
fn a_busy_registry_s_retry_after_comes_up_with_its_answer() {
    let serving = Serving {
        retry_after: Some("7"),
        ..Serving::default()
    };
    let (image, _, _) =
        served_index_with(&["amd64", "arm64"], |_| Some(too_many_requests()), serving);
    let resolved = resolve_for(&image, None, &known(&image), Architecture::Arm64);
    assert!(
        matches!(&resolved, Err(ImageError::Busy { retry_after: Some(after), .. }) if *after == std::time::Duration::from_secs(7)),
        "{resolved:?}"
    );
}

#[test]
fn a_busy_answer_is_not_followed_by_an_ask_for_the_variants() {
    let serving = Serving::default();
    let (image, _, _) = served_index_with(
        &["amd64", "arm64"],
        |_| Some(too_many_requests()),
        serving.clone(),
    );
    let resolved = resolve_for(&image, None, &known(&image), Architecture::Arm64);
    assert!(
        matches!(&resolved, Err(ImageError::Busy { .. })),
        "{resolved:?}"
    );
    assert_eq!(serving.heard(), ["GET latest"]);
}

#[test]
fn a_name_that_still_stands_for_its_index_is_asked_with_a_head_alone() {
    let serving = Serving::default();
    let (image, named, digests) = served_index_with(&["amd64", "arm64"], |_| None, serving.clone());
    let first =
        resolve_knowing(&image, None, &known(&image), Architecture::Arm64, None).expect("resolved");
    assert_eq!(
        first,
        Resolution {
            digest: digests[1].clone(),
            named: named.clone(),
        }
    );
    let before = serving.heard().len();
    let again = resolve_knowing(
        &image,
        None,
        &known(&image),
        Architecture::Arm64,
        Some(&first),
    )
    .expect("resolved again");
    assert_eq!(again, first);
    assert_eq!(serving.heard()[before..], ["HEAD latest"]);
}

#[test]
fn a_name_that_stands_for_another_index_or_whose_head_lacks_the_digest_is_fetched() {
    for head_without_digest in [false, true] {
        let serving = Serving {
            head_without_digest,
            ..Serving::default()
        };
        let (image, named, digests) =
            served_index_with(&["amd64", "arm64"], |_| None, serving.clone());
        let known_before = Resolution {
            digest: ImageDigest::new(format!("sha256:{}", "0".repeat(64))),
            named: if head_without_digest {
                named.clone()
            } else {
                ImageDigest::new(format!("sha256:{}", "1".repeat(64)))
            },
        };
        let again = resolve_knowing(
            &image,
            None,
            &known(&image),
            Architecture::Arm64,
            Some(&known_before),
        )
        .expect("resolved again");
        assert_eq!(
            again,
            Resolution {
                digest: digests[1].clone(),
                named,
            },
            "{head_without_digest}"
        );
        let heard = serving.heard();
        assert_eq!(
            heard.first().map(String::as_str),
            Some("HEAD latest"),
            "{heard:?}"
        );
        assert!(heard.iter().any(|line| line == "GET latest"), "{heard:?}");
    }
}

#[test]
fn a_name_of_one_image_that_answers_a_head_is_not_fetched_again() {
    let (manifest, digest, blobs) =
        manifest_of(a_config(), vec![Layer::tar(a_tar())], architecture());
    let serving = Serving::default();
    let image = serve_with(
        vec![(digest.clone(), MANIFEST, manifest)],
        blobs,
        |_| None,
        serving.clone(),
    );
    let stale = Resolution {
        digest: ImageDigest::new(format!("sha256:{}", "0".repeat(64))),
        named: ImageDigest::new(format!("sha256:{}", "0".repeat(64))),
    };
    let again = resolve_knowing(
        &image,
        None,
        &known(&image),
        Architecture::of_this_host(),
        Some(&stale),
    )
    .expect("resolved again");
    assert_eq!(
        again,
        Resolution {
            digest: ImageDigest::new(digest.clone()),
            named: ImageDigest::new(digest),
        }
    );
    assert_eq!(serving.heard(), ["HEAD latest"]);
}

#[test]
fn a_guest_service_s_files_hold_nothing_of_a_directory_a_layer_removes_and_a_later_one_makes_again()
{
    let (image, digest) = an_app_removed_and_made_again();
    let directory = tempfile::tempdir().expect("a temporary directory");
    let into = directory.path().join("files");
    unpack(&image, &digest, None, &Reach::Operator, &into).expect("the files are unpacked");
    let mut app: Vec<_> = std::fs::read_dir(into.join("app"))
        .expect("/app is made again")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    app.sort();
    assert_eq!(app, ["new.conf"]);
    assert_eq!(
        std::fs::read(into.join("etc/kept")).expect("the file beside"),
        b"kept"
    );
}
