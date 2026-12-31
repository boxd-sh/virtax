use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::failure::{Class, Failure};

const FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
const FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub fn of(headers: &HeaderMap) -> Self {
        match first(headers, &FORWARDED_PROTO) {
            Some(scheme) if scheme.eq_ignore_ascii_case("https") => Self::Https,
            _ => Self::Http,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

fn first<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    headers
        .get(name)?
        .to_str()
        .ok()?
        .split(',')
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn own(headers: &HeaderMap, origin: &HeaderValue) -> bool {
    let Some(host) = first(headers, &FORWARDED_HOST).or_else(|| first(headers, &header::HOST))
    else {
        return false;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    origin.eq_ignore_ascii_case(&format!("{}://{host}", Scheme::of(headers).name()))
}

const SHIELDS: [(HeaderName, &str); 5] = [
    (header::X_FRAME_OPTIONS, "DENY"),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
    ),
    (header::STRICT_TRANSPORT_SECURITY, "max-age=63072000"),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::REFERRER_POLICY, "strict-origin-when-cross-origin"),
];

pub async fn shielded(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in SHIELDS {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

pub async fn same_origin(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let acts = !matches!(*request.method(), Method::GET | Method::HEAD)
        || headers.contains_key(header::UPGRADE);
    if acts
        && let Some(origin) = headers.get(header::ORIGIN)
        && !own(headers, origin)
    {
        return Failure::new(
            Class::Forbidden,
            "the request comes from a page of another site",
        )
        .into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[test]
    fn behind_the_ingress_the_page_is_on_the_forwarded_name_over_tls() {
        let forwarded = headers(&[
            ("host", "10.0.63.10:7480"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "app.cluster.example.com"),
        ]);
        assert_eq!(Scheme::of(&forwarded), Scheme::Https);
        assert!(own(
            &forwarded,
            &HeaderValue::from_static("https://app.cluster.example.com")
        ));
        assert!(!own(
            &forwarded,
            &HeaderValue::from_static("http://app.cluster.example.com")
        ));
        assert!(!own(
            &forwarded,
            &HeaderValue::from_static("https://machine.cluster.example.com")
        ));
    }

    #[test]
    fn a_forwarded_name_at_another_port_is_the_page_s_own() {
        let forwarded = headers(&[
            ("host", "console.example.test:8443"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "console.example.test:8443"),
        ]);
        assert!(own(
            &forwarded,
            &HeaderValue::from_static("https://console.example.test:8443")
        ));
        assert!(!own(
            &forwarded,
            &HeaderValue::from_static("https://console.example.test")
        ));
    }

    #[test]
    fn without_forwarding_the_page_is_on_the_host_it_asked() {
        let direct = headers(&[("host", "localhost:5173")]);
        assert_eq!(Scheme::of(&direct), Scheme::Http);
        assert!(own(
            &direct,
            &HeaderValue::from_static("http://localhost:5173")
        ));
        assert!(!own(&direct, &HeaderValue::from_static("null")));
    }
}
