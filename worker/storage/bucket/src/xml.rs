use quick_xml::Reader;
use quick_xml::events::Event;

/// An S3 error reply's code, as far as the client acts on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Code {
    NoSuchKey,
    NoSuchBucket,
    PreconditionFailed,
    ConditionalRequestConflict,
    SlowDown,
    InternalError,
    ServiceUnavailable,
    NotImplemented,
    MethodNotAllowed,
    InvalidWriteOffset,
    TooManyParts,
    ExpiredToken,
    Other(String),
}

impl Code {
    fn parse(text: &str) -> Self {
        match text {
            "NoSuchKey" => Self::NoSuchKey,
            "NoSuchBucket" => Self::NoSuchBucket,
            "PreconditionFailed" => Self::PreconditionFailed,
            "ConditionalRequestConflict" => Self::ConditionalRequestConflict,
            "SlowDown" => Self::SlowDown,
            "InternalError" => Self::InternalError,
            "ServiceUnavailable" => Self::ServiceUnavailable,
            "NotImplemented" => Self::NotImplemented,
            "MethodNotAllowed" => Self::MethodNotAllowed,
            "InvalidWriteOffset" => Self::InvalidWriteOffset,
            "TooManyParts" => Self::TooManyParts,
            "ExpiredToken" => Self::ExpiredToken,
            other => Self::Other(other.to_owned()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problem {
    pub code: Option<Code>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub key: String,
    pub size: u64,
    pub etag: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub objects: Vec<Listed>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotDeleted {
    pub key: String,
    pub code: Option<Code>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub access_key: String,
    pub secret: String,
    pub token: String,
    pub expiration: String,
}

#[derive(Debug, thiserror::Error)]
pub enum XmlError {
    #[error("the reply is not XML: {0}")]
    Read(#[from] quick_xml::Error),
    #[error("the reply's text is not UTF-8")]
    Text,
    #[error("the reply lacks {0}")]
    Missing(&'static str),
    #[error("the reply's {0} is not a number")]
    Number(&'static str),
}

/// Every element's text with the path of the elements it is in, in order; the
/// replies S3 sends are flat enough that this is all their reading needs.
fn texts(body: &[u8]) -> Result<Vec<(Vec<String>, String)>, XmlError> {
    let mut reader = Reader::from_reader(body);
    reader.config_mut().trim_text(true);
    let mut path: Vec<String> = Vec::new();
    let mut out: Vec<(Vec<String>, String)> = Vec::new();
    let mut joining = false;
    let push =
        |out: &mut Vec<(Vec<String>, String)>, joining: &mut bool, path: &[String], text: &str| {
            match out.last_mut() {
                Some((at, last)) if *joining && at == path => last.push_str(text),
                _ => out.push((path.to_vec(), text.to_owned())),
            }
            *joining = true;
        };
    loop {
        let event = reader.read_event()?;
        if !matches!(event, Event::Text(_) | Event::GeneralRef(_)) {
            joining = false;
        }
        match event {
            Event::Start(start) => {
                path.push(start.local_name().as_ref().to_owned());
            }
            Event::End(_) => {
                path.pop();
            }
            Event::Empty(empty) => {
                let mut at = path.clone();
                at.push(empty.local_name().as_ref().to_owned());
                out.push((at, String::new()));
            }
            Event::Text(text) => {
                push(&mut out, &mut joining, &path, &text.xml10_content());
            }
            Event::GeneralRef(reference) => {
                let mut char = [0; 4];
                let text = match reference.resolve_char_ref().map_err(|_| XmlError::Text)? {
                    Some(found) => &*found.encode_utf8(&mut char),
                    None => match reference.as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    },
                };
                push(&mut out, &mut joining, &path, text);
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

fn ends(path: &[String], tail: &[&str]) -> bool {
    path.len() >= tail.len()
        && path[path.len() - tail.len()..]
            .iter()
            .zip(tail)
            .all(|(have, want)| have == want)
}

/// # Errors
///
/// When the body is not XML; a body with no `Code` gives an empty problem.
pub fn problem(body: &[u8]) -> Result<Problem, XmlError> {
    let mut problem = Problem::default();
    for (path, text) in texts(body)? {
        if ends(&path, &["Error", "Code"]) {
            problem.code = Some(Code::parse(&text));
        } else if ends(&path, &["Error", "Message"]) {
            problem.message = Some(text);
        }
    }
    Ok(problem)
}

/// # Errors
///
/// When the body is not a ListObjectsV2 reply.
pub fn listing(body: &[u8]) -> Result<Listing, XmlError> {
    let mut listing = Listing::default();
    let mut truncated = false;
    let mut key: Option<String> = None;
    let mut size: Option<u64> = None;
    let mut etag: Option<String> = None;
    let flush = |key: &mut Option<String>,
                 size: &mut Option<u64>,
                 etag: &mut Option<String>,
                 objects: &mut Vec<Listed>| {
        if let Some(key) = key.take() {
            objects.push(Listed {
                key,
                size: size.take().unwrap_or(0),
                etag: etag.take(),
            });
        }
    };
    for (path, text) in texts(body)? {
        if ends(&path, &["Contents", "Key"]) {
            flush(&mut key, &mut size, &mut etag, &mut listing.objects);
            key = Some(text);
        } else if ends(&path, &["Contents", "Size"]) {
            size = Some(text.parse().map_err(|_| XmlError::Number("Size"))?);
        } else if ends(&path, &["Contents", "ETag"]) {
            etag = Some(text);
        } else if ends(&path, &["ListBucketResult", "IsTruncated"]) {
            truncated = text == "true";
        } else if ends(&path, &["ListBucketResult", "NextContinuationToken"]) {
            listing.next = Some(text);
        }
    }
    flush(&mut key, &mut size, &mut etag, &mut listing.objects);
    if !truncated {
        listing.next = None;
    }
    Ok(listing)
}

/// The keys a DeleteObjects reply says were not deleted.
///
/// # Errors
///
/// When the body is not XML.
pub fn not_deleted(body: &[u8]) -> Result<Vec<NotDeleted>, XmlError> {
    let mut out = Vec::new();
    let mut current: Option<NotDeleted> = None;
    for (path, text) in texts(body)? {
        if ends(&path, &["DeleteResult", "Error", "Key"]) {
            if let Some(done) = current.take() {
                out.push(done);
            }
            current = Some(NotDeleted {
                key: text,
                code: None,
                message: None,
            });
        } else if ends(&path, &["DeleteResult", "Error", "Code"]) {
            if let Some(current) = current.as_mut() {
                current.code = Some(Code::parse(&text));
            }
        } else if ends(&path, &["DeleteResult", "Error", "Message"])
            && let Some(current) = current.as_mut()
        {
            current.message = Some(text);
        }
    }
    out.extend(current);
    Ok(out)
}

/// # Errors
///
/// When the body is not a CreateSession reply with its credentials.
pub fn session(body: &[u8]) -> Result<Session, XmlError> {
    let (mut access, mut secret, mut token, mut expiration) = (None, None, None, None);
    for (path, text) in texts(body)? {
        if ends(&path, &["Credentials", "AccessKeyId"]) {
            access = Some(text);
        } else if ends(&path, &["Credentials", "SecretAccessKey"]) {
            secret = Some(text);
        } else if ends(&path, &["Credentials", "SessionToken"]) {
            token = Some(text);
        } else if ends(&path, &["Credentials", "Expiration"]) {
            expiration = Some(text);
        }
    }
    Ok(Session {
        access_key: access.ok_or(XmlError::Missing("AccessKeyId"))?,
        secret: secret.ok_or(XmlError::Missing("SecretAccessKey"))?,
        token: token.ok_or(XmlError::Missing("SessionToken"))?,
        expiration: expiration.ok_or(XmlError::Missing("Expiration"))?,
    })
}

/// The body of a DeleteObjects request, quiet so that only failures come back.
#[must_use]
pub fn delete_request(keys: &[&str]) -> Vec<u8> {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><Delete xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Quiet>true</Quiet>"#,
    );
    for key in keys {
        out.push_str("<Object><Key>");
        out.push_str(&quick_xml::escape::escape(*key));
        out.push_str("</Key></Object>");
    }
    out.push_str("</Delete>");
    out.into_bytes()
}

#[cfg(test)]
#[path = "xml_tests.rs"]
mod tests;
