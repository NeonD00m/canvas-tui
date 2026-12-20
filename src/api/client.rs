use std::fmt;
use std::sync::Arc;

use reqwest::header::HeaderValue;
use tokio::sync::Semaphore;

/// Validated, sensitive authentication header value kept out of `Debug` output.
#[derive(Clone)]
pub enum AuthHeader {
    Bearer(HeaderValue),
    Cookie(HeaderValue),
}

impl fmt::Debug for AuthHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthHeader::Bearer(_) => f.debug_tuple("Bearer").field(&"<redacted>").finish(),
            AuthHeader::Cookie(_) => f.debug_tuple("Cookie").field(&"<redacted>").finish(),
        }
    }
}

#[derive(Clone)]
pub struct CanvasClient {
    pub(crate) base: reqwest::Url,
    pub(crate) http: reqwest::Client,
    pub(crate) auth: AuthHeader,
    pub(crate) api_slot: Arc<Semaphore>,
}

impl fmt::Debug for CanvasClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanvasClient")
            .field("origin", &self.base.origin().ascii_serialization())
            .field("auth", &self.auth)
            .finish()
    }
}
