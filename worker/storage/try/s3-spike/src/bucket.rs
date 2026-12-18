//! A bucket of an S3-compatible store, spoken to with requests signed by
//! hand (AWS Signature Version 4), so that the spike needs no client crate
//! and what it times is the store, not a library's retries.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Where the bucket is and the key that reaches it, all from the environment
/// of the host the spike runs on: nothing of it is printed.
pub struct Bucket {
    client: reqwest::Client,
    endpoint: url::Url,
    bucket: String,
    region: String,
    access: String,
    secret: String,
    style: Style,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Style {
    /// `https://endpoint/bucket/key`
    Path,
    /// `https://bucket.endpoint/key`
    Virtual,
}

/// What a request came to, and how long it took: to its first byte (the
/// headers) and to its last.
pub struct Answer {
    pub status: u16,
    pub etag: Option<String>,
    pub body: bytes::Bytes,
    pub first: Duration,
    pub whole: Duration,
}

fn variable(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set in the environment"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut padded = [0u8; BLOCK];
    if key.len() > BLOCK {
        padded[..32].copy_from_slice(&sha256(key));
    } else {
        padded[..key.len()].copy_from_slice(key);
    }
    let inner: Vec<u8> = padded.iter().map(|byte| byte ^ 0x36).collect();
    let outer: Vec<u8> = padded.iter().map(|byte| byte ^ 0x5c).collect();
    let mut hasher = Sha256::new();
    hasher.update(&inner);
    hasher.update(data);
    let inside = hasher.finalize();
    let mut hasher = Sha256::new();
    hasher.update(&outer);
    hasher.update(inside);
    hasher.finalize().to_vec()
}

/// RFC 3986's encoding as SigV4 wants it: unreserved characters as they
/// are, `/` too when `slash` is kept.
fn encode(text: &str, slash: bool) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(byte));
            }
            b'/' if slash => encoded.push('/'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// SigV4's signature of a request to S3 whose `headers` are sorted and
/// lowercase: the signed headers' names, and the signature.
#[allow(clippy::too_many_arguments)]
fn sign(
    secret: &str,
    region: &str,
    stamp: &str,
    method: &str,
    path: &str,
    query: &str,
    headers: &[(String, String)],
    payload: &str,
) -> (String, String) {
    let day = &stamp[..8];
    let canonical_headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let names = headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!("{method}\n{path}\n{query}\n{canonical_headers}\n{names}\n{payload}");
    let scope = format!("{day}/{region}/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
        hex(&sha256(canonical.as_bytes()))
    );
    let mut key = hmac(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    for part in [region.as_bytes(), b"s3", b"aws4_request"] {
        key = hmac(&key, part);
    }
    (names, hex(&hmac(&key, to_sign.as_bytes())))
}

impl Bucket {
    /// From `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `S3_TEST_ENDPOINT`
    /// and `S3_TEST_BUCKET`, and `S3_TEST_REGION` when set.
    pub fn from_environment(style: Style, region: Option<String>) -> anyhow::Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let endpoint: url::Url = variable("S3_TEST_ENDPOINT")?
            .parse()
            .context("S3_TEST_ENDPOINT is not a URL")?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .pool_max_idle_per_host(256)
            .build()?;
        Ok(Self {
            client,
            endpoint,
            bucket: variable("S3_TEST_BUCKET")?,
            region: region
                .or_else(|| std::env::var("S3_TEST_REGION").ok())
                .unwrap_or_else(|| "us-east-1".to_owned()),
            access: variable("AWS_ACCESS_KEY_ID")?,
            secret: variable("AWS_SECRET_ACCESS_KEY")?,
            style,
        })
    }

    fn host_and_path(&self, key: &str) -> anyhow::Result<(String, String)> {
        let host = self
            .endpoint
            .host_str()
            .context("the endpoint has no host")?;
        let host = match self.endpoint.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        Ok(match self.style {
            Style::Path => (
                host,
                format!("/{}/{}", encode(&self.bucket, false), encode(key, true)),
            ),
            Style::Virtual => (
                format!("{}.{host}", self.bucket),
                format!("/{}", encode(key, true)),
            ),
        })
    }

    /// Sends one signed request. `query` is given as pairs, `headers` are
    /// sent and signed.
    pub async fn send(
        &self,
        method: reqwest::Method,
        key: &str,
        query: &[(&str, &str)],
        headers: &[(&str, String)],
        body: bytes::Bytes,
    ) -> anyhow::Result<Answer> {
        let (host, path) = self.host_and_path(key)?;
        let now = jiff::Timestamp::now();
        let stamp = now.strftime("%Y%m%dT%H%M%SZ").to_string();
        let mut pairs: Vec<(String, String)> = query
            .iter()
            .map(|(name, value)| (encode(name, false), encode(value, false)))
            .collect();
        pairs.sort();
        let canonical_query = pairs
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("&");
        let payload = "UNSIGNED-PAYLOAD";
        let mut signed: Vec<(String, String)> = vec![
            ("host".to_owned(), host.clone()),
            ("x-amz-content-sha256".to_owned(), payload.to_owned()),
            ("x-amz-date".to_owned(), stamp.clone()),
        ];
        for (name, value) in headers {
            signed.push((name.to_lowercase(), value.trim().to_owned()));
        }
        signed.sort();
        let (signed_names, signature) = sign(
            &self.secret,
            &self.region,
            &stamp,
            method.as_str(),
            &path,
            &canonical_query,
            &signed,
            payload,
        );
        let scope = format!("{}/{}/s3/aws4_request", &stamp[..8], self.region);
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_names}, Signature={signature}",
            self.access
        );
        let scheme = self.endpoint.scheme();
        let url = match canonical_query.is_empty() {
            true => format!("{scheme}://{host}{path}"),
            false => format!("{scheme}://{host}{path}?{canonical_query}"),
        };
        let mut request = self
            .client
            .request(method, url)
            .header("authorization", authorization);
        for (name, value) in &signed {
            if name != "host" {
                request = request.header(name.as_str(), value.as_str());
            }
        }
        let started = Instant::now();
        let response = request.body(body).send().await?;
        let first = started.elapsed();
        let status = response.status().as_u16();
        let etag = response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await?;
        Ok(Answer {
            status,
            etag,
            body,
            first,
            whole: started.elapsed(),
        })
    }

    pub async fn put(
        &self,
        key: &str,
        data: bytes::Bytes,
        headers: &[(&str, String)],
    ) -> anyhow::Result<Answer> {
        self.send(reqwest::Method::PUT, key, &[], headers, data)
            .await
    }

    pub async fn get(&self, key: &str, range: Option<(u64, u64)>) -> anyhow::Result<Answer> {
        let headers: Vec<(&str, String)> = range
            .map(|(from, len)| ("range", format!("bytes={from}-{}", from + len - 1)))
            .into_iter()
            .collect();
        self.send(
            reqwest::Method::GET,
            key,
            &[],
            &headers,
            bytes::Bytes::new(),
        )
        .await
    }

    pub async fn delete(&self, key: &str) -> anyhow::Result<Answer> {
        self.send(reqwest::Method::DELETE, key, &[], &[], bytes::Bytes::new())
            .await
    }

    /// The keys under `prefix`, from one ListObjectsV2.
    pub async fn list(&self, prefix: &str) -> anyhow::Result<(Answer, Vec<String>)> {
        let answer = self
            .send(
                reqwest::Method::GET,
                "",
                &[("list-type", "2"), ("prefix", prefix)],
                &[],
                bytes::Bytes::new(),
            )
            .await?;
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        let keys = text
            .split("<Key>")
            .skip(1)
            .filter_map(|part| part.split("</Key>").next())
            .map(str::to_owned)
            .collect();
        Ok((answer, keys))
    }

    /// One DeleteObjects of `keys`, its body's SHA-256 sent as the checksum.
    pub async fn delete_many(&self, keys: &[String]) -> anyhow::Result<Answer> {
        if keys.len() > 1000 {
            bail!("a DeleteObjects takes at most 1,000 keys");
        }
        let mut xml = String::from("<Delete><Quiet>true</Quiet>");
        for key in keys {
            xml.push_str(&format!("<Object><Key>{key}</Key></Object>"));
        }
        xml.push_str("</Delete>");
        let checksum = base64::engine::general_purpose::STANDARD.encode(sha256(xml.as_bytes()));
        self.send(
            reqwest::Method::POST,
            "",
            &[("delete", "")],
            &[
                ("x-amz-checksum-sha256", checksum),
                ("x-amz-sdk-checksum-algorithm", "SHA256".to_owned()),
            ],
            bytes::Bytes::from(xml),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231's second case.
    #[test]
    fn hmac_is_hmac_sha256() {
        assert_eq!(
            hex(&hmac(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// The GET Object example of AWS's "Signature Calculations for the
    /// Authorization Header" for S3.
    #[test]
    fn the_signature_is_aws_example() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let headers: Vec<(String, String)> = [
            ("host", "examplebucket.s3.amazonaws.com"),
            ("range", "bytes=0-9"),
            ("x-amz-content-sha256", empty),
            ("x-amz-date", "20130524T000000Z"),
        ]
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
        let (names, signature) = sign(
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "us-east-1",
            "20130524T000000Z",
            "GET",
            "/test.txt",
            "",
            &headers,
            empty,
        );
        assert_eq!(names, "host;range;x-amz-content-sha256;x-amz-date");
        assert_eq!(
            signature,
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn a_key_keeps_its_slashes_and_encodes_the_rest() {
        assert_eq!(encode("a b/c~", true), "a%20b/c~");
        assert_eq!(encode("a/b", false), "a%2Fb");
    }
}
