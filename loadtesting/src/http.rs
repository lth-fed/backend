use serde::Deserialize;

use crate::error::{Error, Result, ResultContext as _, error};

/// Decodes a JSON body, turning a non-success status into a descriptive error.
pub async fn decode_success<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
    context: &str,
) -> Result<T> {
    if !response.status().is_success() {
        return Err(response_error(response, context).await);
    }
    response.json().await.context(format!("decode {context}"))
}

pub async fn response_error(response: reqwest::Response, context: &str) -> Error {
    let status = response.status();
    let body = limited_body(response).await;
    error(format!("{context} returned {status}: {body}"))
}

pub async fn limited_body(response: reqwest::Response) -> String {
    response
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(1_000)
        .collect()
}
