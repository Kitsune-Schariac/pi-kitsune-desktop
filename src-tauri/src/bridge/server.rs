//! 本地内部 HTTP/1.1 控制面 (`127.0.0.1:0`)：
//! - 零额外 Web 框架依赖（纯 `tokio::net::TcpListener`），严格监听本机回环；
//! - 所有请求强制经 `Authorization: Bearer <KITSUNE_INSTANCE_TOKEN>` 鉴权，由服务端反查权威 `TokenBinding`，
//!   绝不信任客户端自报的 `runtime_id`；
//! - Stage 2 暴露 `GET /api/v1/runtime/policy`（供 Pi 控制扩展），Stage 3 挂载 `POST /api/v1/tools/{list,call}`。

use crate::backends::AccessMode;
use crate::runtime::pool::{RuntimePool, TokenBinding};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub type ToolDispatchFuture = Pin<Box<dyn Future<Output = (u16, Value)> + Send>>;
pub type ToolDispatcher =
    Arc<dyn Fn(TokenBinding, String /* path */, Value /* body */) -> ToolDispatchFuture + Send + Sync>;

pub struct BridgeServerHandle {
    pub base_url: String,
    #[allow(dead_code)]
    pub port: u16,
}

const MAX_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;

pub async fn start_bridge_server(
    pool: Arc<RuntimePool>,
    tool_dispatcher: Option<ToolDispatcher>,
) -> Result<BridgeServerHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("绑定本地 Bridge 端口失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取 Bridge 监听地址失败: {e}"))?
        .port();
    let base_url = format!("http://127.0.0.1:{port}");
    pool.set_bridge_base_url(base_url.clone());

    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let pool = Arc::clone(&pool);
                    let dispatcher = tool_dispatcher.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, pool, dispatcher).await;
                    });
                }
                Err(e) => {
                    eprintln!("[bridge_server] accept 出错: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    });

    Ok(BridgeServerHandle { base_url, port })
}

async fn write_json_response(stream: &mut TcpStream, status: u16, body: &Value) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        501 => "Not Implemented",
        _ => "Internal Server Error",
    };
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(&payload).await;
    let _ = stream.flush().await;
}

async fn handle_connection(
    mut stream: TcpStream,
    pool: Arc<RuntimePool>,
    tool_dispatcher: Option<ToolDispatcher>,
) {
    let mut reader = BufReader::new(&mut stream);
    let mut req_line = String::new();
    match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reader.read_line(&mut req_line),
    )
    .await
    {
        Ok(Ok(n)) if n > 0 => {}
        _ => return,
    }

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let raw_target = parts.next().unwrap_or("").to_string();
    let path = raw_target
        .split('?')
        .next()
        .unwrap_or("")
        .to_string();

    let mut auth_header: Option<String> = None;
    let mut content_length: usize = 0;

    loop {
        let mut line = String::new();
        match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            reader.read_line(&mut line),
        )
        .await
        {
            Ok(Ok(0)) | Err(_) => return,
            Ok(Ok(_)) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    if k.eq_ignore_ascii_case("authorization") {
                        auth_header = Some(v.trim().to_string());
                    } else if k.eq_ignore_ascii_case("content-length") {
                        content_length = v.trim().parse::<usize>().unwrap_or(0);
                    }
                }
            }
            Ok(Err(_)) => return,
        }
    }

    if content_length > MAX_HTTP_BODY_BYTES {
        let _ = reader;
        write_json_response(
            &mut stream,
            413,
            &json!({ "error": "request body too large" }),
        )
        .await;
        return;
    }

    let mut body_buf = vec![0u8; content_length];
    if content_length > 0 {
        if tokio::time::timeout(
            std::time::Duration::from_secs(10),
            reader.read_exact(&mut body_buf),
        )
        .await
        .is_err()
        {
            return;
        }
    }
    drop(reader);

    // 鉴权：严格按每实例 Bearer Token 反查权威身份
    let token = auth_header
        .as_deref()
        .and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(tok) = token else {
        write_json_response(&mut stream, 401, &json!({ "error": "missing bearer token" })).await;
        return;
    };
    let Some(binding) = pool.lookup_token(tok) else {
        write_json_response(&mut stream, 401, &json!({ "error": "invalid instance token" })).await;
        return;
    };

    if method == "GET" && path == "/api/v1/runtime/policy" {
        let access_str = match binding.access_mode {
            AccessMode::ReadOnly => "read_only",
            AccessMode::ReadWrite => "read_write",
        };
        let cfg = crate::bridge::config::load_bridge_config();
        write_json_response(
            &mut stream,
            200,
            &json!({
                "accessMode": access_str,
                "confineToCwd": binding.confine_to_cwd,
                "bridgeEnabled": binding.bridge_enabled,
                "allowExecute": cfg.allow_execute,
                "allowAgentWorktreeMerge": cfg.allow_agent_worktree_merge,
                "readonlyAllowTools": ["read", "grep", "find", "ls"],
            }),
        )
        .await;
        return;
    }

    if method == "POST" && (path == "/api/v1/tools/list" || path == "/api/v1/tools/call") {
        let parsed: Value = if body_buf.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(&body_buf) {
                Ok(v) => v,
                Err(_) => {
                    write_json_response(&mut stream, 400, &json!({ "error": "invalid json body" }))
                        .await;
                    return;
                }
            }
        };
        if let Some(dispatcher) = tool_dispatcher {
            let (status, resp_body) = dispatcher(binding, path, parsed).await;
            write_json_response(&mut stream, status, &resp_body).await;
        } else {
            write_json_response(
                &mut stream,
                501,
                &json!({ "error": "bridge tool engine not enabled yet" }),
            )
            .await;
        }
        return;
    }

    write_json_response(&mut stream, 404, &json!({ "error": "not found" })).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::AgentKind;
    use crate::runtime::event_hub::AgentEventHub;
    use crate::runtime::pool::SessionRole;

    #[tokio::test]
    async fn policy_endpoint_enforces_per_instance_token_and_returns_live_policy() {
        let hub = Arc::new(AgentEventHub::new_headless());
        let pool = Arc::new(RuntimePool::new(hub));
        let token = "test-token-abc".to_string();
        pool.register_token(
            token.clone(),
            TokenBinding {
                runtime_id: "rt_1".into(),
                session_id: "sess_1".into(),
                agent_kind: AgentKind::Pi,
                cwd: ".".into(),
                role: SessionRole::UserPrimary,
                access_mode: AccessMode::ReadOnly,
                confine_to_cwd: true,
                bridge_enabled: false,
            },
        );

        let handle = start_bridge_server(Arc::clone(&pool), None).await.unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // 无 Token → 401
        let r_unauth = client
            .get(format!("{}/api/v1/runtime/policy", handle.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(r_unauth.status().as_u16(), 401);

        // 有效 Token → 200 且返回精确策略
        let r_ok = client
            .get(format!("{}/api/v1/runtime/policy", handle.base_url))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_ok.status().as_u16(), 200);
        let body: Value = serde_json::from_str(&r_ok.text().await.unwrap()).unwrap();
        assert_eq!(body["accessMode"], "read_only");
        assert_eq!(body["confineToCwd"], true);
        assert_eq!(body["bridgeEnabled"], false);
    }
}
