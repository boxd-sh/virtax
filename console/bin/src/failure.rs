use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};

pub use virtax_client::shape::Class;

fn status(class: Class) -> StatusCode {
    match class {
        Class::Invalid => StatusCode::BAD_REQUEST,
        Class::Forbidden => StatusCode::FORBIDDEN,
        Class::Missing => StatusCode::NOT_FOUND,
        Class::Conflict => StatusCode::CONFLICT,
        Class::Exhausted => StatusCode::TOO_MANY_REQUESTS,
        Class::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub class: Class,
    pub reason: String,
    pub details: Map<String, Value>,
}

impl Failure {
    pub fn new(class: Class, reason: impl Into<String>) -> Self {
        Self {
            class,
            reason: reason.into(),
            details: Map::new(),
        }
    }

    #[must_use]
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.details.insert(name.to_owned(), value.into());
        self
    }

    pub fn unproven() -> Self {
        Self::new(Class::Forbidden, "the call does not prove who is calling")
    }

    pub fn no_such_attempt() -> Self {
        Self::new(
            Class::Missing,
            "no such sign-in is under way; it may have taken too long",
        )
    }

    pub fn to_json(&self) -> Value {
        let mut fields = Map::new();
        fields.insert("failure".to_owned(), self.class.name().into());
        fields.insert("reason".to_owned(), self.reason.clone().into());
        for (name, value) in &self.details {
            fields.entry(name.clone()).or_insert_with(|| value.clone());
        }
        Value::Object(fields)
    }
}

#[derive(Clone)]
pub(crate) struct FailureReason(pub String);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let reason = self.reason.clone();
        let mut response = (status(self.class), Json(self.to_json())).into_response();
        response.extensions_mut().insert(FailureReason(reason));
        response
    }
}
