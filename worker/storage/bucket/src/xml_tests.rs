use super::*;

#[test]
fn an_error_reply_gives_its_code_and_message() {
    let body = br#"<?xml version="1.0" encoding="UTF-8"?>
<Error><Code>PreconditionFailed</Code><Message>At least one of the pre-conditions you specified did not hold</Message><Condition>If-Match</Condition><RequestId>R</RequestId></Error>"#;
    assert_eq!(
        problem(body).expect("read"),
        Problem {
            code: Some(Code::PreconditionFailed),
            message: Some(
                "At least one of the pre-conditions you specified did not hold".to_owned()
            ),
        }
    );
    assert_eq!(
        problem(b"<Error><Code>Weird</Code></Error>")
            .expect("read")
            .code,
        Some(Code::Other("Weird".to_owned()))
    );
    assert_eq!(problem(b"").expect("read"), Problem::default());
}

#[test]
fn a_listing_gives_its_objects_and_the_token_only_while_truncated() {
    let body = br#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Name>b</Name><Prefix>p/</Prefix><KeyCount>2</KeyCount><MaxKeys>2</MaxKeys><IsTruncated>true</IsTruncated>
  <Contents><Key>p/a&amp;b</Key><LastModified>2026-12-18T00:00:00.000Z</LastModified><ETag>&quot;e1&quot;</ETag><Size>4194304</Size><StorageClass>STANDARD</StorageClass></Contents>
  <Contents><Key>p/c&#38;d&#x3c;</Key><ETag>"e2"</ETag><Size>7</Size></Contents>
  <NextContinuationToken>t-1</NextContinuationToken>
</ListBucketResult>"#;
    let read = listing(body).expect("read");
    assert_eq!(
        read.objects,
        [
            Listed {
                key: "p/a&b".to_owned(),
                size: 4_194_304,
                etag: Some("\"e1\"".to_owned()),
            },
            Listed {
                key: "p/c&d<".to_owned(),
                size: 7,
                etag: Some("\"e2\"".to_owned()),
            },
        ]
    );
    assert_eq!(read.next.as_deref(), Some("t-1"));
    let last = br"<ListBucketResult><IsTruncated>false</IsTruncated><NextContinuationToken>stale</NextContinuationToken></ListBucketResult>";
    assert_eq!(listing(last).expect("read"), Listing::default());
}

#[test]
fn a_delete_reply_gives_the_keys_not_deleted() {
    let body = br#"<?xml version="1.0" encoding="UTF-8"?>
<DeleteResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Deleted><Key>gone</Key></Deleted>
  <Error><Key>a</Key><Code>AccessDenied</Code><Message>Access Denied</Message></Error>
  <Error><Key>b</Key><Code>InternalError</Code></Error>
</DeleteResult>"#;
    let read = not_deleted(body).expect("read");
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].key, "a");
    assert_eq!(read[0].code, Some(Code::Other("AccessDenied".to_owned())));
    assert_eq!(read[1].code, Some(Code::InternalError));
    assert!(not_deleted(b"<DeleteResult/>").expect("read").is_empty());
}

#[test]
fn a_session_reply_gives_its_credentials() {
    let body = br#"<?xml version="1.0" encoding="UTF-8"?>
<CreateSessionResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Credentials><SessionToken>tok</SessionToken><SecretAccessKey>sec</SecretAccessKey><AccessKeyId>acc</AccessKeyId><Expiration>2026-12-18T10:05:00Z</Expiration></Credentials></CreateSessionResult>"#;
    let read = session(body).expect("read");
    assert_eq!(read.access_key, "acc");
    assert_eq!(read.token, "tok");
    assert_eq!(read.expiration, "2026-12-18T10:05:00Z");
    assert!(matches!(
        session(b"<CreateSessionResult/>"),
        Err(XmlError::Missing(_))
    ));
}

#[test]
fn a_delete_request_escapes_its_keys_and_asks_quietly() {
    let body = String::from_utf8(delete_request(&["p/a&b", "p/<c>"])).expect("text");
    assert!(body.contains("<Quiet>true</Quiet>"));
    assert!(body.contains("<Key>p/a&amp;b</Key><"));
    assert!(body.contains("<Key>p/&lt;c&gt;</Key>"));
}

/// A listing's object and a delete's failure are each their element's
/// children, in whatever order they come.
#[test]
fn an_object_listed_and_a_key_not_deleted_are_read_whatever_their_children_s_order() {
    let listed = listing(
        br#"<ListBucketResult><Contents><Size>5</Size><ETag>"a"</ETag><Key>p/a</Key></Contents><Contents><Key>p/b</Key><Size>9</Size></Contents><Contents><ETag>"c"</ETag><Key>p/c</Key><Size>7</Size></Contents><Contents><Size>3</Size></Contents><IsTruncated>false</IsTruncated></ListBucketResult>"#,
    )
    .expect("read");
    assert_eq!(
        listed.objects,
        vec![
            Listed {
                key: "p/a".to_owned(),
                size: 5,
                etag: Some("\"a\"".to_owned()),
            },
            Listed {
                key: "p/b".to_owned(),
                size: 9,
                etag: None,
            },
            Listed {
                key: "p/c".to_owned(),
                size: 7,
                etag: Some("\"c\"".to_owned()),
            },
        ],
        "one with no key is no object"
    );
    let not = not_deleted(
        b"<DeleteResult><Error><Code>AccessDenied</Code><Message>m1</Message><Key>p/a</Key></Error><Error><Key>p/b</Key><Code>SlowDown</Code></Error><Error><Message>m3</Message><Key>p/c</Key></Error></DeleteResult>",
    )
    .expect("read");
    assert_eq!(
        not,
        vec![
            NotDeleted {
                key: "p/a".to_owned(),
                code: Some(Code::Other("AccessDenied".to_owned())),
                message: Some("m1".to_owned()),
            },
            NotDeleted {
                key: "p/b".to_owned(),
                code: Some(Code::SlowDown),
                message: None,
            },
            NotDeleted {
                key: "p/c".to_owned(),
                code: None,
                message: Some("m3".to_owned()),
            },
        ]
    );
}
