use std::convert::Infallible;

use bytes::Bytes;
use http::header::{self, HeaderValue};
use http::uri::Authority;
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

use super::preface::Ends;
use crate::state::{DnsName, Learned, Mode, View};

const CHALLENGES: &str = "/.well-known/acme-challenge/";

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Proof(String),
    Redirect(String),
    Refused,
}

pub async fn connection(stream: TcpStream, ends: Ends, learned: Learned) {
    let service = hyper::service::service_fn(move |request: Request<Incoming>| {
        let view = learned.borrow().clone();
        async move { Ok::<_, Infallible>(respond(answer(&view, &request))) }
    });
    if let Err(error) = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await
    {
        tracing::debug!(caller = %ends.caller, %error, "a connection to port 80 ended");
    }
}

fn answer<B>(view: &View, request: &Request<B>) -> Answer {
    if request.method() == Method::GET
        && let Some(token) = request.uri().path().strip_prefix(CHALLENGES)
    {
        return view.challenge(token).map_or(Answer::Refused, |challenge| {
            Answer::Proof(challenge.answer.clone())
        });
    }
    let Some(name) = asked_for(request) else {
        return Answer::Refused;
    };
    match view.host_for(&name).map(|host| &host.mode) {
        Some(Mode::Http { .. }) => {
            let path = request
                .uri()
                .path_and_query()
                .map_or("/", http::uri::PathAndQuery::as_str);
            Answer::Redirect(format!("https://{name}{path}"))
        }
        Some(Mode::Tls { .. } | Mode::Pass) | None => Answer::Refused,
    }
}

fn asked_for<B>(request: &Request<B>) -> Option<DnsName> {
    let authority = match request.headers().get(header::HOST) {
        Some(host) => host.to_str().ok()?.parse::<Authority>().ok()?,
        None => request.uri().authority()?.clone(),
    };
    authority.host().parse().ok()
}

fn respond(answer: Answer) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::new()));
    match answer {
        Answer::Proof(proof) => {
            *response.body_mut() = Full::new(Bytes::from(proof));
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        }
        Answer::Redirect(to) => {
            *response.status_mut() = StatusCode::PERMANENT_REDIRECT;
            if let Ok(location) = HeaderValue::from_str(&to) {
                response.headers_mut().insert(header::LOCATION, location);
            }
        }
        Answer::Refused => *response.status_mut() = StatusCode::NOT_FOUND,
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: &str = r#"
        [[hosts]]
        id = "web"
        hostname = "*.example.com"
        mode = "http"
        certificate = "c1"
        to = { machine = "m1", port = 8080 }

        [[hosts]]
        id = "through"
        hostname = "pass.example.com"
        mode = "pass"
        to = { machine = "m1", port = 8443 }

        [[challenges]]
        token = "abc"
        answer = "abc.key"
    "#;

    fn ask(view: &View, host: &str, path: &str) -> Answer {
        let request = Request::get(path).header("host", host).body(()).unwrap();
        answer(view, &request)
    }

    #[test]
    fn port_80_proves_redirects_and_refuses() {
        let view: View = toml::from_str(VIEW).unwrap();
        assert_eq!(
            ask(&view, "x", "/.well-known/acme-challenge/abc"),
            Answer::Proof("abc.key".to_owned())
        );
        assert_eq!(
            ask(&view, "a.example.com", "/.well-known/acme-challenge/nope"),
            Answer::Refused
        );
        assert_eq!(
            ask(&view, "A.example.com:80", "/p?q=1"),
            Answer::Redirect("https://a.example.com/p?q=1".to_owned())
        );
        assert_eq!(ask(&view, "pass.example.com", "/"), Answer::Refused);
        assert_eq!(ask(&view, "other.org", "/"), Answer::Refused);
    }
}
