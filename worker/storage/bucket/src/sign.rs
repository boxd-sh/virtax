use std::fmt;
use std::fmt::Write as _;

use http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use http::{HeaderMap, Method};
use jiff::Timestamp;
use sha2::{Digest, Sha256};

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// A secret that never shows in a log or a debug print.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub const fn new(secret: String) -> Self {
        Self(secret)
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// What a request carries beside its key to prove a temporary credential.
#[derive(Clone, Debug)]
pub enum Token {
    /// A temporary credential of STS: `x-amz-security-token`.
    Security(Secret),
    /// An S3 Express One Zone session: `x-amz-s3session-token`.
    Session(Secret),
}

#[derive(Clone, Debug)]
pub struct Credentials {
    pub access_key: String,
    pub secret: Secret,
    pub token: Option<Token>,
}

/// Where the key comes from, asked at each request: the one way a key reaches
/// the client, so it is held only where the provider keeps it.
#[derive(Clone)]
pub enum Provider {
    /// A key given: the configuration's, or one a function finds.
    Given(std::sync::Arc<dyn Fn() -> Result<Credentials, String> + Send + Sync>),
    /// The host's own, from its instance role, kept fresh by the client.
    Host(std::sync::Arc<crate::host::HostCredentials>),
}

impl Provider {
    pub fn new(provide: impl Fn() -> Result<Credentials, String> + Send + Sync + 'static) -> Self {
        Self::Given(std::sync::Arc::new(provide))
    }

    #[must_use]
    pub fn fixed(credentials: Credentials) -> Self {
        Self::new(move || Ok(credentials.clone()))
    }

    /// The host's credentials from the metadata service at `metadata`
    /// ([`crate::METADATA`] on an EC2 instance).
    #[must_use]
    pub fn host(metadata: std::net::SocketAddr) -> Self {
        Self::Host(crate::host::HostCredentials::new(metadata))
    }

    /// # Errors
    ///
    /// When the provider has no key to give.
    pub fn get(&self) -> Result<Credentials, String> {
        match self {
            Self::Given(provide) => provide(),
            Self::Host(host) => host.get(),
        }
    }
}

impl std::fmt::Debug for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Given(_) => f.write_str("Provider::Given"),
            Self::Host(_) => f.write_str("Provider::Host"),
        }
    }
}

/// The name a request is signed for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    S3,
    S3Express,
}

impl Service {
    const fn name(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::S3Express => "s3express",
        }
    }
}

/// What the signature says of the body.
#[derive(Clone, Copy, Debug)]
pub enum Payload<'a> {
    Empty,
    /// The body's own SHA-256, for a body small enough to hash (a request's XML).
    Hashed(&'a [u8]),
    /// Not hashed: over TLS, with the body's CRC32C in its own header.
    Unsigned,
}

impl Payload<'_> {
    fn hash(self) -> String {
        match self {
            Self::Empty => EMPTY_SHA256.to_owned(),
            Self::Hashed(body) => hex(&Sha256::digest(body)),
            Self::Unsigned => "UNSIGNED-PAYLOAD".to_owned(),
        }
    }
}

pub struct Request<'a> {
    pub method: &'a Method,
    /// The path as the key gives it, not encoded: `/bucket/key` or `/key`.
    pub path: &'a str,
    /// The query's names and values, not encoded.
    pub query: &'a [(&'a str, &'a str)],
    pub payload: Payload<'a>,
}

#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error("a header's value is not text that can be signed: {0}")]
    HeaderValue(HeaderName),
    #[error("the signature does not make a header value")]
    Authorization,
}

/// SigV4 (AWS's "Authenticating Requests: Using the Authorization Header"): every
/// header in `headers` is signed, so a caller puts there only what is sent.
pub struct Signer<'a> {
    pub region: &'a str,
    pub service: Service,
    pub credentials: &'a Credentials,
}

impl Signer<'_> {
    /// Adds `x-amz-date`, `x-amz-content-sha256`, the token's header and the
    /// authorization to `headers`.
    ///
    /// # Errors
    ///
    /// When a header given cannot be signed.
    pub fn sign(
        &self,
        request: &Request<'_>,
        headers: &mut HeaderMap,
        at: Timestamp,
    ) -> Result<(), SignError> {
        let time = at.strftime("%Y%m%dT%H%M%SZ").to_string();
        let date = &time[..8];
        let payload = request.payload.hash();
        headers.insert(
            HeaderName::from_static("x-amz-date"),
            value(&time, "x-amz-date")?,
        );
        headers.insert(
            HeaderName::from_static("x-amz-content-sha256"),
            value(&payload, "x-amz-content-sha256")?,
        );
        if let Some(token) = &self.credentials.token {
            let (name, secret) = match token {
                Token::Security(secret) => ("x-amz-security-token", secret),
                Token::Session(secret) => ("x-amz-s3session-token", secret),
            };
            headers.insert(HeaderName::from_static(name), value(secret.expose(), name)?);
        }
        let (canonical, signed) = canonical_request(request, headers, &payload)?;
        let scope = format!(
            "{date}/{}/{}/aws4_request",
            self.region,
            self.service.name()
        );
        let to_sign = format!(
            "{ALGORITHM}\n{time}\n{scope}\n{}",
            hex(&Sha256::digest(canonical.as_bytes()))
        );
        let signature = hex(&hmac(&self.key(date), to_sign.as_bytes()));
        let authorization = format!(
            "{ALGORITHM} Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            self.credentials.access_key
        );
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&authorization).map_err(|_| SignError::Authorization)?,
        );
        Ok(())
    }

    fn key(&self, date: &str) -> [u8; 32] {
        let secret = format!("AWS4{}", self.credentials.secret.expose());
        let dated = hmac(secret.as_bytes(), date.as_bytes());
        let regional = hmac(&dated, self.region.as_bytes());
        let serviced = hmac(&regional, self.service.name().as_bytes());
        hmac(&serviced, b"aws4_request")
    }
}

fn value(text: &str, name: &'static str) -> Result<HeaderValue, SignError> {
    HeaderValue::from_str(text).map_err(|_| SignError::HeaderValue(HeaderName::from_static(name)))
}

fn canonical_request(
    request: &Request<'_>,
    headers: &HeaderMap,
    payload: &str,
) -> Result<(String, String), SignError> {
    let mut query: Vec<(String, String)> = request
        .query
        .iter()
        .map(|(name, value)| (encode(name, true), encode(value, true)))
        .collect();
    query.sort();
    let query = query
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut names: Vec<&HeaderName> = headers.keys().collect();
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    let mut canonical_headers = String::new();
    for name in &names {
        let values = headers
            .get_all(*name)
            .iter()
            .map(|value| {
                value
                    .to_str()
                    .map(squeeze)
                    .map_err(|_| SignError::HeaderValue((*name).clone()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let _ = writeln!(canonical_headers, "{}:{}", name.as_str(), values.join(","));
    }
    let signed = names
        .iter()
        .map(|name| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{query}\n{canonical_headers}\n{signed}\n{payload}",
        request.method.as_str(),
        encode(request.path, false),
    );
    Ok((canonical, signed))
}

fn squeeze(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// URI encoding as SigV4 asks: every byte but the unreserved ones, and `/` kept in
/// a path. S3 encodes a path once only.
fn encode(text: &str, slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            b'/' if !slash => out.push('/'),
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

/// The path of a request, encoded as it is sent, the same way it was signed.
#[must_use]
pub fn encoded_path(path: &str) -> String {
    encode(path, false)
}

/// A query as it is sent, encoded the same way it was signed.
#[must_use]
pub fn encoded_query(query: &[(&str, &str)]) -> String {
    query
        .iter()
        .map(|(name, value)| match value.is_empty() {
            true => encode(name, true),
            false => format!("{}={}", encode(name, true), encode(value, true)),
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
#[path = "sign_tests.rs"]
mod tests;
