// Route-to-loader dispatch. Implemented in Commit 2+.

use crate::api::client::CanvasClient;
use crate::models::common::{ApiError, ApiErrorKind};
use crate::state::{LoadReply, LoadRequest};

pub async fn load_view(_client: CanvasClient, request: LoadRequest) -> LoadReply {
    LoadReply {
        ticket: request.ticket,
        result: Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "route loader not yet wired",
        )),
    }
}
