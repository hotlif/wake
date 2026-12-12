use super::{ProxyRule, StopSignal};
use actix_web::{HttpRequest, HttpResponse, web};
use std::time::Duration;

use futures_util::StreamExt as _;

/// 已编译的代理规则（pathRewrite 正则预编译）。
pub(super) struct CompiledProxy {
    connect_timeout_ms: Option<u64>,
    request_timeout_ms: Option<u64>,
    pub(super) ws: bool,
    pub(super) context: Vec<String>,
    pub(super) target: String,
    rewrites: Vec<(regex::Regex, String)>,
    change_origin: bool,
}

impl CompiledProxy {
    pub(super) fn compile(rule: ProxyRule) -> Self {
        let mut rewrites = Vec::new();
        for (pat, rep) in rule.path_rewrite {
            match regex::Regex::new(&pat) {
                Ok(re) => rewrites.push((re, rep)),
                Err(e) => {
                    eprintln!("  代理 pathRewrite 正则非法 `{pat}`：{e}（跳过该改写）");
                }
            }
        }
        Self {
            connect_timeout_ms: rule.connect_timeout_ms,
            request_timeout_ms: rule.request_timeout_ms,
            ws: rule.ws,
            context: rule.context,
            target: rule.target,
            rewrites,
            change_origin: rule.change_origin,
        }
    }

    /// 路径是否命中本规则的任一 context 前缀。
    pub(super) fn matches(&self, path: &str) -> bool {
        self.context.iter().any(|c| path.starts_with(c.as_str()))
    }

    /// 应用 pathRewrite（按序正则替换）。
    pub(super) fn rewrite(&self, path: &str) -> String {
        let mut rewritten = path.to_string();
        for (re, rep) in &self.rewrites {
            rewritten = re.replace(&rewritten, rep.as_str()).into_owned();
        }
        rewritten
    }

    fn upstream_url(&self, req: &HttpRequest) -> String {
        let base = self.target.trim_end_matches('/');
        let mut url = format!("{base}{}", self.rewrite(req.path()));
        if !req.query_string().is_empty() {
            url.push('?');
            url.push_str(req.query_string());
        }
        url
    }
}

/// Relay only after a successful upstream handshake; each direction is backpressured.
pub(super) async fn forward_websocket(
    req: &HttpRequest,
    body: web::Payload,
    proxy: &CompiledProxy,
    stop: &StopSignal,
) -> HttpResponse {
    use futures_util::SinkExt as _;
    let url = proxy.upstream_url(req);
    let client = awc::Client::default();
    const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;
    let mut request = client.ws(url).max_frame_size(MAX_FRAME_SIZE);
    for (name, value) in req.headers() {
        if matches!(
            name.as_str(),
            "host"
                | "connection"
                | "upgrade"
                | "content-length"
                | "sec-websocket-key"
                | "sec-websocket-version"
                | "sec-websocket-extensions"
                | "sec-websocket-protocol"
        ) {
            continue;
        }
        request = request.set_header(name.clone(), value.clone());
    }
    if !proxy.change_origin
        && let Some(host) = req.headers().get("host")
    {
        request = request.set_header("host", host.clone());
    }
    if let Some(protocols) = req
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|value| value.to_str().ok())
    {
        request = request.protocols(protocols.split(',').map(str::trim));
    }
    let (upstream_response, upstream) = match request.connect().await {
        Ok(connection) => connection,
        Err(error) => {
            return HttpResponse::BadGateway()
                .body(format!("wake proxy: WebSocket handshake failed: {error}"));
        }
    };
    let protocols = upstream_response
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|value| value.to_str().ok())
        .into_iter()
        .collect::<Vec<_>>();
    let (response, mut session, incoming) =
        match actix_ws::handle_with_protocols(req, body, &protocols) {
            Ok(connection) => connection,
            Err(error) => return error.error_response(),
        };
    let mut incoming = incoming.max_frame_size(MAX_FRAME_SIZE);
    let mut stopped = stop.subscribe();
    actix_web::rt::spawn(async move {
        if *stopped.borrow() {
            return;
        }
        let (mut sink, mut stream) = upstream.split();
        let closing_session = session.clone();
        let to_upstream = async move {
            while let Some(Ok(message)) = incoming.next().await {
                let closing = match &message {
                    actix_ws::Message::Close(reason) => Some(reason.clone()),
                    _ => None,
                };
                if sink.send(message).await.is_err() {
                    return None;
                }
                if let Some(reason) = closing {
                    return reason;
                }
            }
            None
        };
        let to_downstream = async move {
            while let Some(Ok(frame)) = stream.next().await {
                let sent = match frame {
                    awc::ws::Frame::Text(bytes) => match String::from_utf8(bytes.to_vec()) {
                        Ok(text) => session.text(text).await,
                        Err(_) => break,
                    },
                    awc::ws::Frame::Binary(bytes) => session.binary(bytes).await,
                    awc::ws::Frame::Ping(bytes) => session.ping(&bytes).await,
                    awc::ws::Frame::Pong(bytes) => session.pong(&bytes).await,
                    awc::ws::Frame::Continuation(item) => session.continuation(item).await,
                    awc::ws::Frame::Close(reason) => {
                        let _ = session.close(reason).await;
                        return;
                    }
                };
                if sent.is_err() {
                    return;
                }
            }
            let _ = session.close(None).await;
        };
        tokio::select! {
            reason = to_upstream => { let _ = closing_session.close(reason).await; },
            _ = to_downstream => {},
            _ = stopped.changed() => {},
        }
    });
    response
}

fn proxy_hop_header(name: &str, headers: &actix_web::http::header::HeaderMap) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    ) || headers
        .get_all("connection")
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case(name))
}

/// Stream the upstream response with downstream backpressure (including unbounded SSE).
pub(super) async fn forward(
    req: &HttpRequest,
    body: web::Bytes,
    proxy: &CompiledProxy,
) -> HttpResponse {
    use actix_web::http::header;

    let url = proxy.upstream_url(req);

    // The connector deadline is independent of the request-through-headers deadline.
    // Disable awc's implicit five-second request limit for normal slow APIs and SSE.
    let mut client = awc::Client::builder()
        .connector(awc::Connector::new().timeout(Duration::from_millis(
            proxy.connect_timeout_ms.unwrap_or(5000),
        )))
        .disable_timeout();
    if let Some(timeout) = proxy.request_timeout_ms.filter(|timeout| *timeout > 0) {
        client = client.timeout(Duration::from_millis(timeout));
    }
    let client = client.finish();
    // no_decompress：保持上游压缩体与 Content-Encoding 头一致（不解压后再原样转发头）。
    let mut fwd = client.request(req.method().clone(), &url).no_decompress();
    for (name, value) in req.headers() {
        // 跳过 Host（按 change_origin 决定）、hop-by-hop 与由 body 重算的 Content-Length。
        if name == header::HOST
            || name == header::CONTENT_LENGTH
            || proxy_hop_header(name.as_str(), req.headers())
        {
            continue;
        }
        fwd = fwd.insert_header((name.clone(), value.clone()));
    }
    // change_origin=false → 保留原始 Host；true → 不设，awc 从 target URL 自动填 target host。
    if !proxy.change_origin
        && let Some(h) = req.headers().get(header::HOST)
    {
        fwd = fwd.insert_header((header::HOST, h.clone()));
    }

    match fwd.send_body(body).await {
        Ok(resp) => {
            let mut builder = HttpResponse::build(resp.status());
            for (name, value) in resp.headers() {
                if proxy_hop_header(name.as_str(), resp.headers()) || name == header::CONTENT_LENGTH
                {
                    continue;
                }
                builder.append_header((name.clone(), value.clone()));
            }
            builder.streaming(resp)
        }
        Err(e) => {
            HttpResponse::BadGateway().body(format!(
                "wake proxy: 转发到 {} 失败：{e}；上游执行结果可能未知，Wake 未自动重试；写请求重试前请确认执行结果",
                proxy.target
            ))
        }
    }
}
