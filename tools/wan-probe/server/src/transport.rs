// SPDX-License-Identifier: GPL-3.0-only
use super::rooms::Coordinator;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use std::{
    convert::Infallible,
    io,
    pin::Pin,
    sync::{atomic::Ordering::Relaxed, Arc},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

// Count below TLS, so handshake and polling overhead appear in the benchmark.
// TCP/IP headers, retransmits and unrelated host traffic are outside this scope.
struct Counted {
    socket: TcpStream,
    service: Arc<Coordinator>,
}

impl AsyncRead for Counted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.socket).poll_read(cx, buf);
        self.service
            .traffic
            .https_in
            .fetch_add((buf.filled().len() - before) as u64, Relaxed);
        result
    }
}

impl AsyncWrite for Counted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.socket).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &result {
            self.service.traffic.https_out.fetch_add(*n as u64, Relaxed);
        }
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

pub async fn serve(
    listener: TcpListener,
    tls: TlsAcceptor,
    state: Arc<Coordinator>,
) -> io::Result<()> {
    let capacity = Arc::new(Semaphore::new(state.max_connections()));
    loop {
        let permit = Arc::clone(&capacity).acquire_owned().await.unwrap();
        let (socket, peer) = listener.accept().await?;
        let tls = tls.clone();
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _permit = permit;
            let io = Counted {
                socket,
                service: Arc::clone(&state),
            };
            let Ok(Ok(tls_stream)) = timeout(Duration::from_secs(5), tls.accept(io)).await else {
                return;
            };
            let handler = service_fn(move |req| {
                let state = Arc::clone(&state);
                async move { Ok::<_, Infallible>(state.handle(peer.ip().to_canonical(), req).await) }
            });
            let connection = http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(tls_stream), handler);
            let _ = timeout(Duration::from_secs(10), connection).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{generate_simple_self_signed, CertifiedKey};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{
        rustls::{
            pki_types::{PrivatePkcs8KeyDer, ServerName},
            ClientConfig, RootCertStore, ServerConfig,
        },
        TlsConnector,
    };

    #[tokio::test]
    async fn tls_exchange_retries_limits_and_measurements() {
        let CertifiedKey { cert, key_pair } =
            generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        let client = TlsConnector::from(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        ));
        let tls = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(key_pair.serialize_der()).into(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(serve(
            listener,
            TlsAcceptor::from(Arc::new(tls)),
            Arc::new(Coordinator::new(Some("test"))),
        ));
        let request = |method: &str, path: &str, body: &str, auth: &str| {
            let message = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {auth}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let client = client.clone();
            async move {
                let socket = TcpStream::connect(addr).await.unwrap();
                let mut tls = client
                    .connect(ServerName::try_from("localhost").unwrap(), socket)
                    .await
                    .unwrap();
                tls.write_all(message.as_bytes()).await.unwrap();
                let mut response = Vec::new();
                tls.read_to_end(&mut response).await.unwrap();
                let wire = String::from_utf8(response).unwrap();
                let (headers, body) = wire.split_once("\r\n\r\n").unwrap();
                let code = headers
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .parse::<u16>()
                    .unwrap();
                (code, body.to_owned())
            }
        };
        let base = format!("/v1/rooms/{}", "a".repeat(32));
        let offer = format!("{base}/offer");
        let answer = format!("{base}/answer");
        let sdp = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=candidate:1 1 UDP 1 192.0.2.1 45000 typ host\r\n";
        assert_eq!(request("PUT", &offer, sdp, "wrong").await.0, 401);
        assert_eq!(request("GET", &offer, "", "test").await.0, 204);
        assert_eq!(request("PUT", &answer, sdp, "test").await.0, 409);
        for _ in 0..2 {
            assert_eq!(request("PUT", &offer, sdp, "test").await.0, 204);
        }
        assert_eq!(
            request(
                "PUT",
                &offer,
                &format!("{sdp}a=ice-options:trickle\r\n"),
                "test"
            )
            .await
            .0,
            409
        );
        assert_eq!(
            request(
                "PUT",
                &answer,
                &sdp.replace("typ host", "typ relay"),
                "test"
            )
            .await
            .0,
            400
        );
        assert_eq!(
            request("PUT", &answer, &"a".repeat(32769), "test").await.0,
            413
        );
        assert_eq!(request("PUT", &answer, sdp, "test").await.0, 204);
        assert_eq!(
            request("GET", &answer, "", "test").await,
            (200, sdp.to_string())
        );
        let (code, caps_body) = request("GET", "/v2/capabilities", "", "").await;
        assert_eq!(code, 200);
        let caps: serde_json::Value = serde_json::from_str(&caps_body).unwrap();
        assert_eq!(caps["protocol"], 2);
        assert!(caps["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "pair-code-v1"));
        assert_eq!(request("POST", "/v2/capabilities", "", "").await.0, 405);
        assert_eq!(request("GET", "/v2/exchange", "", "").await.0, 405);

        let (code, payload) = request("GET", "/v1/stats", "", "test").await;
        assert_eq!(code, 200);
        let stats: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(stats["sdp_out_bytes"].as_u64().unwrap(), sdp.len() as u64);
        assert_eq!(stats["protocol"], 2);
        assert_eq!(stats["online_hosts"], 0);
        assert_eq!(stats["active_pairings"], 0);
        assert!(stats["https_wire_out_bytes"].as_u64().unwrap() > sdp.len() as u64);
        assert!(
            stats["https_wire_in_bytes"].as_u64().unwrap()
                > stats["sdp_in_bytes"].as_u64().unwrap()
        );
        task.abort();
    }
}
