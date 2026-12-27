//! In-process MCP transport pair boundary.
//! Maps to: CC `services/mcp/InProcessTransport.ts`.
//!
//! Upstream purpose:
//! - `InProcessTransport` is one side of a linked client/server MCP transport.
//! - `createLinkedTransportPair()` returns `[clientTransport, serverTransport]`.
//! - `send()` on one side asynchronously calls `onmessage` on the peer.
//! - `close()` on either side closes both sides.
//!
//! [`InProcessRmcpTransport`] is a side as rmcp's transport, which the
//! in-process Claude in Chrome server and its client connect through
//! (`client.rs#serve_in_process_chrome`).

use serde_json::Value;
use std::sync::{Arc, Mutex, Weak};

/// Maps to: CC `Transport.onmessage` callback.
pub type InProcessMessageHandler = Arc<dyn Fn(Value) + Send + Sync + 'static>;
/// Maps to: CC `Transport.onclose` callback.
pub type InProcessCloseHandler = Arc<dyn Fn() + Send + Sync + 'static>;
/// Maps to: CC `Transport.onerror` callback.
pub type InProcessErrorHandler = Arc<dyn Fn(anyhow::Error) + Send + Sync + 'static>;

/// A message on its way to `onmessage`, with the stores it was sent in.
type Delivery = (crate::utils::process_runtime::AsyncContextSnapshot, Value);

#[derive(Default)]
struct InProcessTransportInner {
    peer: Option<Weak<Mutex<InProcessTransportInner>>>,
    closed: bool,
    on_message: Option<InProcessMessageHandler>,
    on_close: Option<InProcessCloseHandler>,
    #[allow(dead_code)]
    on_error: Option<InProcessErrorHandler>,
    /// The messages sent to this side, delivered in order by one task, as
    /// the microtask queue runs them; started by the first.
    deliveries: Option<tokio::sync::mpsc::UnboundedSender<Delivery>>,
}

/// Delivers a side's messages in order: each to the `onmessage` it has
/// when its turn comes, in the stores it was sent in.
async fn deliver_in_order(
    side: Weak<Mutex<InProcessTransportInner>>,
    mut deliveries: tokio::sync::mpsc::UnboundedReceiver<Delivery>,
) {
    while let Some((async_context, message)) = deliveries.recv().await {
        let Some(side) = side.upgrade() else {
            return;
        };
        let handler = side
            .lock()
            .expect("transport lock poisoned")
            .on_message
            .clone();
        if let Some(handler) = handler {
            async_context.sync_scope(|| handler(message));
        }
    }
}

/// Official in-process linked transport.
/// Maps to: CC `services/mcp/InProcessTransport.ts#InProcessTransport`.
#[derive(Clone, Default)]
pub struct InProcessTransport {
    inner: Arc<Mutex<InProcessTransportInner>>,
}

impl InProcessTransport {
    fn set_peer(&self, peer: &InProcessTransport) {
        self.inner.lock().expect("transport lock poisoned").peer =
            Some(Arc::downgrade(&peer.inner));
    }

    /// Maps to: CC `InProcessTransport.start()` (empty start method).
    pub async fn start(&self) -> anyhow::Result<()> {
        Ok(())
    }

    /// Maps to: CC assignable `transport.onmessage` field.
    pub fn set_on_message(&self, handler: Option<InProcessMessageHandler>) {
        self.inner
            .lock()
            .expect("transport lock poisoned")
            .on_message = handler;
    }

    /// Maps to: CC assignable `transport.onclose` field.
    pub fn set_on_close(&self, handler: Option<InProcessCloseHandler>) {
        self.inner.lock().expect("transport lock poisoned").on_close = handler;
    }

    /// Maps to: CC assignable `transport.onerror` field.
    pub fn set_on_error(&self, handler: Option<InProcessErrorHandler>) {
        self.inner.lock().expect("transport lock poisoned").on_error = handler;
    }

    /// Maps to: CC `InProcessTransport.send(message)`: deliver to the peer's
    /// `onmessage` asynchronously, preserving request/response re-entrancy
    /// behavior instead of returning a deferred stub.
    pub async fn send(&self, message: Value) -> anyhow::Result<()> {
        let peer = {
            let inner = self.inner.lock().expect("transport lock poisoned");
            if inner.closed {
                anyhow::bail!("Transport is closed");
            }
            inner.peer.as_ref().and_then(Weak::upgrade)
        };
        let Some(peer) = peer else {
            return Ok(());
        };

        // Maps to CC `InProcessTransport.ts:30-34`: delivery is
        // `queueMicrotask(() => this.peer?.onmessage?.(message))` — async
        // but GUARANTEED on the process loop, and in order. A3 audit
        // (PORTING.md § "Node-async → tokio"): the old `try_current()`
        // spawned onto whatever runtime `send()` ran in — inside a tool call
        // that is the turn's private runtime, and a message in flight when
        // the turn resolves was silently dropped (a lost JSONRPC response = a
        // hung request). The peer's messages go to one task on the process
        // runtime (without one, a thread of its own), which runs them in the
        // order they were sent, as the microtask queue does: an MCP
        // session's `initialize`, then `notifications/initialized`, then its
        // requests.
        //
        // A microtask also runs in the sender's async context, so the
        // receiving side's handler sees the sender's ALS stores; each
        // delivery carries them (PORTING A5). Through rmcp they reach only
        // its receive queue (`InProcessRmcpTransport`).
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        let mut peer_inner = peer.lock().expect("transport lock poisoned");
        let deliveries = peer_inner.deliveries.get_or_insert_with(|| {
            let (deliveries, queue) = tokio::sync::mpsc::unbounded_channel();
            let side = Arc::downgrade(&peer);
            match crate::utils::process_runtime::runtime_handle_for_detached_work() {
                Some(handle) => {
                    handle.spawn(deliver_in_order(side, queue));
                }
                None => {
                    std::thread::spawn(move || {
                        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        {
                            runtime.block_on(deliver_in_order(side, queue));
                        }
                    });
                }
            }
            deliveries
        });
        let _ = deliveries.send((async_context, message));
        Ok(())
    }

    /// Maps to: CC `InProcessTransport.close()`: closing either side closes
    /// both linked transports and fires each side's `onclose` once.
    pub async fn close(&self) -> anyhow::Result<()> {
        let (own_close, peer) = {
            let mut inner = self.inner.lock().expect("transport lock poisoned");
            if inner.closed {
                return Ok(());
            }
            inner.closed = true;
            (
                inner.on_close.clone(),
                inner.peer.as_ref().and_then(Weak::upgrade),
            )
        };

        if let Some(on_close) = own_close {
            on_close();
        }

        if let Some(peer) = peer {
            let peer_close = {
                let mut peer_inner = peer.lock().expect("transport lock poisoned");
                if peer_inner.closed {
                    None
                } else {
                    peer_inner.closed = true;
                    peer_inner.on_close.clone()
                }
            };
            if let Some(on_close) = peer_close {
                on_close();
            }
        }
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().expect("transport lock poisoned").closed
    }
}

/// Official linked-pair factory.
/// Maps to: CC `services/mcp/InProcessTransport.ts#createLinkedTransportPair`.
pub fn create_linked_transport_pair() -> (InProcessTransport, InProcessTransport) {
    let client = InProcessTransport::default();
    let server = InProcessTransport::default();
    client.set_peer(&server);
    server.set_peer(&client);
    (client, server)
}

/// One side of a linked pair as an rmcp transport. Rust-only, with no CC
/// file of its own: it stands for what the SDK's `Protocol.connect`
/// (`shared/protocol.js:215-246`) does with a transport — take its
/// `onmessage` and `onclose` (the SDK keeps any it had and calls them too;
/// nothing sets one before this), and send and close through it. rmcp pulls
/// messages (`receive`) where CC's transport is called back, hence the
/// queue between them; `InProcessTransport` keeps CC's callback fields.
/// Messages go as the JSON-RPC objects CC passes. Dropping it closes the
/// pair, as CC closes a transport whose connection is given up; rmcp drops
/// one without closing it when a handshake fails.
///
/// A5 boundary: a delivery runs in its sender's stores only as far as this
/// queue. rmcp handles each request in a task of its own
/// (`service.rs#spawn_service_task`), which no store reaches, where CC's
/// request handler runs in the sender's. Nothing the Claude in Chrome
/// server runs reads a store.
///
/// A message still on its way when the pair closes is not handled: the
/// stream ends at `onclose`. CC's microtask still delivers it, and the SDK
/// runs its handler (a browser action included) with nowhere to answer.
pub struct InProcessRmcpTransport<R> {
    transport: InProcessTransport,
    messages: tokio::sync::mpsc::UnboundedReceiver<Value>,
    _role: std::marker::PhantomData<fn() -> R>,
}

impl<R> InProcessRmcpTransport<R> {
    pub fn new(transport: InProcessTransport) -> Self {
        let (sender, messages) = tokio::sync::mpsc::unbounded_channel();
        // `onclose` ends the stream once what has arrived is read.
        let sender = Arc::new(Mutex::new(Some(sender)));
        transport.set_on_message(Some(Arc::new({
            let sender = Arc::clone(&sender);
            move |message| {
                if let Some(sender) = sender.lock().expect("transport lock poisoned").as_ref() {
                    let _ = sender.send(message);
                }
            }
        })));
        transport.set_on_close(Some(Arc::new(move || {
            sender.lock().expect("transport lock poisoned").take();
        })));
        Self {
            transport,
            messages,
            _role: std::marker::PhantomData,
        }
    }
}

impl<R> rmcp::transport::Transport<R> for InProcessRmcpTransport<R>
where
    R: rmcp::service::ServiceRole,
    rmcp::service::TxJsonRpcMessage<R>: serde::Serialize,
    rmcp::service::RxJsonRpcMessage<R>: serde::de::DeserializeOwned,
{
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: rmcp::service::TxJsonRpcMessage<R>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        // Queued now, in the order rmcp calls this, not when rmcp gets to
        // polling the future (each send is a task of its own there).
        // `InProcessTransport::send` has no await point, so its first poll
        // completes it.
        let sent = match serde_json::to_value(item) {
            Ok(message) => futures::FutureExt::now_or_never(self.transport.send(message))
                .unwrap_or_else(|| Err(anyhow::anyhow!("in-process send did not complete")))
                .map_err(std::io::Error::other),
            Err(error) => Err(std::io::Error::other(error)),
        };
        std::future::ready(sent)
    }

    fn receive(
        &mut self,
    ) -> impl std::future::Future<Output = Option<rmcp::service::RxJsonRpcMessage<R>>> + Send {
        async move {
            loop {
                let message = self.messages.recv().await?;
                // CC's SDK reports a message it cannot read to `onerror`
                // and goes on; both ends are rmcp's own, so none is
                // expected.
                match serde_json::from_value(message) {
                    Ok(message) => return Some(message),
                    Err(error) => {
                        tracing::debug!("in-process transport: unreadable message: {error}")
                    }
                }
            }
        }
    }

    fn close(&mut self) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send {
        let transport = self.transport.clone();
        async move { transport.close().await.map_err(std::io::Error::other) }
    }
}

impl<R> Drop for InProcessRmcpTransport<R> {
    fn drop(&mut self) {
        // `close` has no await point, so its first poll completes it.
        let _ = futures::FutureExt::now_or_never(self.transport.close());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn in_process_transport_delivers_to_peer_onmessage_asynchronously() {
        let (client, server) = create_linked_transport_pair();
        let (tx, rx) = async_channel::bounded(1);
        server.set_on_message(Some(Arc::new(move |message| {
            tx.try_send(message).unwrap();
        })));

        client
            .send(serde_json::json!({ "jsonrpc": "2.0", "method": "ping" }))
            .await
            .unwrap();

        eprintln!("in-process transport: waiting for the peer's onmessage");
        let message = rx.recv().await.unwrap();
        assert_eq!(message["method"].as_str(), Some("ping"));
        assert!(!client.is_closed());
        assert!(!server.is_closed());
    }

    /// `queueMicrotask` runs in order: an MCP session's `initialize`, then
    /// `notifications/initialized`, then its requests. One side's messages
    /// reach the peer's `onmessage` in the order they were sent.
    #[tokio::test]
    async fn in_process_transport_delivers_one_sides_messages_in_send_order() {
        let (client, server) = create_linked_transport_pair();
        let (tx, rx) = async_channel::unbounded();
        server.set_on_message(Some(Arc::new(move |message: Value| {
            tx.try_send(message["id"].as_u64().unwrap()).unwrap();
        })));

        for id in 0..200u64 {
            client
                .send(serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": "ping" }))
                .await
                .unwrap();
        }

        let mut received = Vec::new();
        for _ in 0..200 {
            received.push(rx.recv().await.unwrap());
        }
        assert_eq!(received, (0..200).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn in_process_transport_close_closes_both_sides_once() {
        let (client, server) = create_linked_transport_pair();
        let closed = Arc::new(AtomicUsize::new(0));
        let client_closed = closed.clone();
        client.set_on_close(Some(Arc::new(move || {
            client_closed.fetch_add(1, Ordering::SeqCst);
        })));
        let server_closed = closed.clone();
        server.set_on_close(Some(Arc::new(move || {
            server_closed.fetch_add(1, Ordering::SeqCst);
        })));

        client.close().await.unwrap();
        client.close().await.unwrap();

        assert!(client.is_closed());
        assert!(server.is_closed());
        assert_eq!(closed.load(Ordering::SeqCst), 2);
        let error = server
            .send(serde_json::json!({ "jsonrpc": "2.0", "method": "after-close" }))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Transport is closed");
    }
}
