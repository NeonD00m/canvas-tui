use std::future::Future;
use std::io;

use rmcp::RoleServer;
use rmcp::model::{
    ClientJsonRpcMessage, ClientRequest, ErrorCode, ErrorData, ServerJsonRpcMessage,
};
use rmcp::transport::{Transport, async_rw::AsyncRwTransport};

pub(super) fn stdio() -> impl Transport<RoleServer, Error = io::Error> {
    let (input, output) = rmcp::transport::stdio();
    DiscoveryFallback {
        inner: AsyncRwTransport::new_server(input, output),
        initializing: true,
    }
}

/// Keep the stream open for clients that probe for stateless MCP before `initialize`.
struct DiscoveryFallback<T> {
    inner: T,
    initializing: bool,
}

impl<T: Transport<RoleServer>> Transport<RoleServer> for DiscoveryFallback<T> {
    type Error = T::Error;

    fn send(
        &mut self,
        message: ServerJsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.send(message)
    }

    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        while self.initializing {
            let message = self.inner.receive().await?;
            let ClientJsonRpcMessage::Request(request) = &message else {
                return Some(message);
            };
            match &request.request {
                ClientRequest::CustomRequest(probe) if probe.method == "server/discover" => {
                    // This server speaks initialize-based MCP. Signal that the host can fall back
                    // on the same stream, before rmcp enforces the initialize handshake.
                    let error =
                        ErrorData::new(ErrorCode::METHOD_NOT_FOUND, "Method not found", None);
                    let reply = ServerJsonRpcMessage::error(error, Some(request.id.clone()));
                    self.inner.send(reply).await.ok()?;
                }
                ClientRequest::InitializeRequest(_) => {
                    self.initializing = false;
                    return Some(message);
                }
                _ => return Some(message),
            }
        }
        self.inner.receive().await
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.inner.close().await
    }
}
