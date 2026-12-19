use super::*;

fn example() -> Credentials {
    Credentials {
        access_key: "AKIAIOSFODNN7EXAMPLE".to_owned(),
        secret: Secret::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_owned()),
        token: None,
    }
}

fn at() -> Timestamp {
    "2013-05-24T00:00:00Z".parse().expect("a time")
}

fn signed(
    method: &Method,
    path: &str,
    query: &[(&str, &str)],
    payload: Payload<'_>,
    extra: &[(&'static str, &str)],
) -> (String, HeaderMap) {
    let credentials = example();
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::HOST,
        HeaderValue::from_static("examplebucket.s3.amazonaws.com"),
    );
    for (name, value) in extra {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_str(value).expect("a value"),
        );
    }
    Signer {
        region: "us-east-1",
        service: Service::S3,
        credentials: &credentials,
    }
    .sign(
        &Request {
            method,
            path,
            query,
            payload,
        },
        &mut headers,
        at(),
    )
    .expect("signed");
    let authorization = headers[AUTHORIZATION].to_str().expect("text").to_owned();
    (authorization, headers)
}

fn signature(authorization: &str) -> &str {
    authorization
        .rsplit_once("Signature=")
        .map_or("", |(_, signature)| signature)
}

#[test]
fn aws_s_example_of_a_ranged_get_is_signed_as_aws_signs_it() {
    let (authorization, _) = signed(
        &Method::GET,
        "/test.txt",
        &[],
        Payload::Empty,
        &[("range", "bytes=0-9")],
    );
    assert_eq!(
        authorization,
        "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
    );
}

#[test]
fn aws_s_example_of_a_put_with_a_dollar_in_its_key_is_signed_as_aws_signs_it() {
    let (authorization, headers) = signed(
        &Method::PUT,
        "/test$file.text",
        &[],
        Payload::Hashed(b"Welcome to Amazon S3."),
        &[
            ("date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
        ],
    );
    assert_eq!(
        headers["x-amz-content-sha256"],
        "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072"
    );
    assert_eq!(
        signature(&authorization),
        "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
    );
}

#[test]
fn aws_s_example_of_a_listing_with_a_query_is_signed_as_aws_signs_it() {
    let (authorization, _) = signed(
        &Method::GET,
        "/",
        &[("max-keys", "2"), ("prefix", "J")],
        Payload::Empty,
        &[],
    );
    assert_eq!(
        signature(&authorization),
        "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
    );
}

#[test]
fn a_session_s_token_is_sent_and_signed_in_its_own_header() {
    let mut credentials = example();
    credentials.token = Some(Token::Session(Secret::new("the-session".to_owned())));
    let mut headers = HeaderMap::new();
    headers.insert(http::header::HOST, HeaderValue::from_static("b.example"));
    Signer {
        region: "us-east-1",
        service: Service::S3Express,
        credentials: &credentials,
    }
    .sign(
        &Request {
            method: &Method::GET,
            path: "/k",
            query: &[],
            payload: Payload::Unsigned,
        },
        &mut headers,
        at(),
    )
    .expect("signed");
    assert_eq!(headers["x-amz-s3session-token"], "the-session");
    assert_eq!(headers["x-amz-content-sha256"], "UNSIGNED-PAYLOAD");
    let authorization = headers[AUTHORIZATION].to_str().expect("text");
    assert!(authorization.contains("/us-east-1/s3express/aws4_request"));
    assert!(authorization.contains("x-amz-s3session-token"));
    assert!(
        !format!("{credentials:?}").contains("wJalr"),
        "the secret never shows"
    );
}

#[test]
fn hmac_sha256_gives_rfc_4231_s_vectors() {
    assert_eq!(
        hex(&hmac(&[0x0b; 20], b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    assert_eq!(
        hex(&hmac(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    assert_eq!(
        hex(&hmac(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
}

#[test]
fn a_key_s_path_is_encoded_once_with_its_slashes_kept() {
    assert_eq!(encoded_path("/pool/a b/c+d~"), "/pool/a%20b/c%2Bd~");
    assert_eq!(
        encoded_query(&[("list-type", "2"), ("prefix", "p/q"), ("delete", "")]),
        "list-type=2&prefix=p%2Fq&delete"
    );
}
