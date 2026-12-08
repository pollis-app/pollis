//! LiveKit's network transport for a self-hosted server (#2400).
//!
//! The LiveKit SDK opens its signalling WebSocket and makes its few HTTP calls (connection
//! validation) through whatever `livekit_net` has registered, falling back to its own client with
//! Mozilla's roots. For a self-hosted server [`install`] registers one that uses the server's
//! certificate trust ([`crate::server_trust`]): the pinned certificate, or what the OS trusts.
//! Pollis cloud registers nothing and keeps the SDK's own client. Media itself is WebRTC (DTLS),
//! not TLS, and is untouched.

use std::sync::Arc;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use livekit_net::{
    Header, HttpClient, HttpMethod, HttpResponse, TransportError, WsClient, WsConnectResult, WsConnection,
};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

type WebSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Register a transport using `tls` for LiveKit in this process. Once per process; a later call
/// is ignored by `livekit_net` (first registration wins).
pub(crate) fn install(mut tls: rustls::ClientConfig) {
    // A WebSocket upgrade is HTTP/1.1; offering h2 could have the server pick it.
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let transport = Arc::new(ServerTransport { tls: Arc::new(tls) });
    livekit_net::set_ws_client(transport.clone());
    livekit_net::set_http_client(transport);
}

struct ServerTransport {
    tls: Arc<rustls::ClientConfig>,
}

#[async_trait::async_trait]
impl WsClient for ServerTransport {
    async fn connect(
        &self,
        url: String,
        headers: Vec<Header>,
        timeout_ms: u64,
    ) -> Result<WsConnectResult, TransportError> {
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|e| TransportError::Connection(e.to_string()))?;
        for h in &headers {
            let name: http::header::HeaderName =
                h.name.parse().map_err(|_| TransportError::Other("bad header name".into()))?;
            let value = http::header::HeaderValue::from_str(&h.value)
                .map_err(|_| TransportError::Other("bad header value".into()))?;
            request.headers_mut().insert(name, value);
        }
        let connect = tokio_tungstenite::connect_async_tls_with_config(
            request,
            None,
            false,
            Some(Connector::Rustls(self.tls.clone())),
        );
        let (ws, _) = tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), connect)
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(|e| TransportError::Connection(crate::commands::mls::ds_client::error_chain(&e)))?;
        let (writer, reader) = ws.split();
        Ok(WsConnectResult {
            connection: Arc::new(Connection { writer: Mutex::new(writer), reader: Mutex::new(reader) }),
        })
    }
}

/// One signalling WebSocket: binary frames only cross; control frames are handled here.
struct Connection {
    writer: Mutex<SplitSink<WebSocket, Message>>,
    reader: Mutex<SplitStream<WebSocket>>,
}

#[async_trait::async_trait]
impl WsConnection for Connection {
    async fn send(&self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.writer
            .lock()
            .await
            .send(Message::Binary(frame.into()))
            .await
            .map_err(|e| TransportError::Connection(e.to_string()))
    }

    async fn recv(&self) -> Result<Option<Vec<u8>>, TransportError> {
        let mut reader = self.reader.lock().await;
        loop {
            match reader.next().await {
                Some(Ok(Message::Binary(data))) => return Ok(Some(data.to_vec())),
                Some(Ok(Message::Ping(payload))) => {
                    let _ = self.writer.lock().await.send(Message::Pong(payload)).await;
                }
                // Signalling never sends text; pongs and raw frames carry nothing for the SDK.
                Some(Ok(Message::Pong(_) | Message::Frame(_) | Message::Text(_))) => continue,
                Some(Ok(Message::Close(_))) | None => return Ok(None),
                Some(Err(WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake))) => return Ok(None),
                Some(Err(WsError::Io(ref e))) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Some(Err(WsError::ConnectionClosed | WsError::AlreadyClosed)) => return Ok(None),
                Some(Err(e)) => return Err(TransportError::Connection(e.to_string())),
            }
        }
    }

    async fn close(&self) {
        let _ = self.writer.lock().await.close().await;
    }
}

#[async_trait::async_trait]
impl HttpClient for ServerTransport {
    /// Through the shared HTTP client, which already carries the server's trust.
    async fn request(
        &self,
        method: HttpMethod,
        url: String,
        headers: Vec<Header>,
        body: Option<Vec<u8>>,
    ) -> Result<HttpResponse, TransportError> {
        let client = pollis_relay::http::http_client(None);
        let mut request = match method {
            HttpMethod::Get => client.get(&url),
            HttpMethod::Post => client.post(&url),
        };
        for h in headers {
            request = request.header(h.name, h.value);
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let resp = request.send().await.map_err(|e| {
            if e.is_timeout() {
                TransportError::Timeout
            } else {
                TransportError::Connection(crate::commands::mls::ds_client::error_chain(&e))
            }
        })?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value.to_str().ok().map(|v| Header { name: name.as_str().to_owned(), value: v.to_owned() })
            })
            .collect();
        let body = resp.bytes().await.map_err(|e| TransportError::Connection(e.to_string()))?.to_vec();
        Ok(HttpResponse { status, headers, body })
    }
}
