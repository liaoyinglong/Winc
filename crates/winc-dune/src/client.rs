//! 本地回环 `duneagent` WebSocket RPC 客户端（基于同步 `tungstenite` 与独立 IO 线程）。

use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use tungstenite::Message;
use tungstenite::protocol::frame::coding::CloseCode;
use winc_config::Json;

use crate::protocol::{AgentId, DaemonEvent};

/// 连接超时时间。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// 读写轮询超时（让后台线程快速响应发包与关闭指令）。
const IO_POLL_TIMEOUT: Duration = Duration::from_millis(25);

/// 从守护进程推送给界面线程的事件。
#[derive(Debug)]
pub enum DaemonEventMsg {
    /// WebSocket 握手成功。
    Connected,
    /// 一条 RPC 响应。
    RpcResponse {
        /// 与 [`DaemonClient::rpc`] 返回值匹配的请求 ID。
        id: String,
        /// 成功时为 `data`，失败时为错误描述。
        result: Result<Json, String>,
    },
    /// 守护进程广播事件。
    Event {
        /// 工作区键。
        workspace_key: String,
        /// 后端 Agent。
        agent_id: AgentId,
        /// 解码后的事件。
        event: DaemonEvent,
    },
    /// 连接断开或建立失败。
    Disconnected(String),
}

enum ClientCommand {
    SendText(String),
    Close,
}

/// 解析出的本地 `duneagent` 连接信息。
#[derive(Debug, Clone)]
pub struct DaemonEndpoint {
    /// 回环主机（`127.0.0.1`、`localhost` 或 `::1`）。
    pub host: String,
    /// 端口号。
    pub port: u16,
    /// 完整 WebSocket URL（含认证 token，**禁止写入日志**）。
    pub url: String,
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn duneagent_home() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("DUNEAGENT_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".config").join("duneagent"))
}

/// 读取 `daemon.json` 并校验回环地址与 token，返回 WebSocket URL。
///
/// # Errors
/// 守护进程未启动、状态文件不可读或包含非回环地址时返回错误。
pub fn daemon_url() -> Result<DaemonEndpoint, String> {
    let dir = duneagent_home()
        .ok_or_else(|| "Cannot locate home directory for duneagent config.".to_owned())?;
    let state_path = dir.join("daemon.json");
    let raw = std::fs::read_to_string(&state_path).map_err(|_| {
        "Dune daemon is not running. Run `duneagent daemon start`, then Retry.".to_owned()
    })?;
    let json = Json::parse(&raw)
        .ok_or_else(|| "Invalid local duneagent state. Restart the daemon.".to_owned())?;
    let raw_host = json.get("host").and_then(Json::as_str).unwrap_or("");
    let host = match raw_host {
        "0.0.0.0" | "localhost" => "127.0.0.1",
        "::" => "::1",
        other => other,
    };
    if !matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return Err("Invalid local duneagent state (non-loopback host). Restart the daemon.".to_owned());
    }
    let port_f = json
        .get("port")
        .and_then(Json::as_number)
        .ok_or_else(|| "Invalid local duneagent state (missing port). Restart the daemon.".to_owned())?;
    if !port_f.is_finite() || port_f.fract() != 0.0 || !(1.0..=65535.0).contains(&port_f) {
        return Err("Invalid local duneagent state (invalid port). Restart the daemon.".to_owned());
    }
    let port = port_f as u16;
    let token = json
        .get("token")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Invalid local duneagent state (missing token). Restart the daemon.".to_owned())?;
    let host_part = if host == "::1" { "[::1]" } else { host };
    let url = format!(
        "ws://{host_part}:{port}/ws?token={}",
        percent_encode(token)
    );
    Ok(DaemonEndpoint {
        host: host.to_owned(),
        port,
        url,
    })
}

/// 异步线程驱动的 `duneagent` WebSocket 客户端句柄。
pub struct DaemonClient {
    tx: Sender<ClientCommand>,
    next_id: AtomicU64,
}

impl std::fmt::Debug for DaemonClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonClient").finish_non_exhaustive()
    }
}

impl DaemonClient {
    /// 启动后台线程连接本地 `duneagent` 守护进程。
    ///
    /// 每当收到消息或连接状态变化时调用 `wake` 唤醒界面事件循环。
    #[must_use]
    pub fn connect(wake: impl Fn() + Send + Sync + 'static) -> (Self, Receiver<DaemonEventMsg>) {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ClientCommand>();
        let (ev_tx, ev_rx) = mpsc::channel::<DaemonEventMsg>();
        let wake = Arc::new(wake);
        thread::Builder::new()
            .name("winc-dune-ws".to_owned())
            .spawn(move || run_ws_loop(cmd_rx, ev_tx, wake))
            .ok();
        (
            Self {
                tx: cmd_tx,
                next_id: AtomicU64::new(1),
            },
            ev_rx,
        )
    }

    /// 发送一条 RPC 请求并返回生成的请求 ID。
    pub fn rpc(&self, method: &str, params: Json) -> Result<String, String> {
        let id = format!("winc-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let msg = Json::object([
            ("type", Json::String("req".to_owned())),
            ("id", Json::String(id.clone())),
            ("method", Json::String(method.to_owned())),
            ("params", params),
        ]);
        self.tx
            .send(ClientCommand::SendText(msg.write(0)))
            .map_err(|_| "Dune is disconnected.".to_owned())?;
        Ok(id)
    }

    /// 订阅指定工作区、Agent 与会话的事件流。
    pub fn subscribe(
        &self,
        panel_id: &str,
        cwd: &str,
        agent: AgentId,
        session_id: Option<&str>,
    ) -> Result<(), String> {
        let msg = Json::object([
            ("type", Json::String("subscribe".to_owned())),
            ("clientPanelId", Json::String(panel_id.to_owned())),
            ("cwd", Json::String(cwd.to_owned())),
            ("agentId", Json::String(agent.as_str().to_owned())),
            (
                "sessionId",
                session_id.map_or(Json::Null, |s| Json::String(s.to_owned())),
            ),
            ("unreadCount", Json::Number(0.0)),
        ]);
        self.tx
            .send(ClientCommand::SendText(msg.write(0)))
            .map_err(|_| "Dune is disconnected.".to_owned())
    }

    /// 取消订阅面板事件。
    pub fn unsubscribe(&self, panel_id: &str) {
        let msg = Json::object([
            ("type", Json::String("unsubscribe".to_owned())),
            ("clientPanelId", Json::String(panel_id.to_owned())),
        ]);
        let _ = self.tx.send(ClientCommand::SendText(msg.write(0)));
    }

    /// 请求关闭 WebSocket 连接并退出后台线程。
    pub fn close(&self) {
        let _ = self.tx.send(ClientCommand::Close);
    }
}

impl Drop for DaemonClient {
    fn drop(&mut self) {
        self.close();
    }
}

fn connect_loopback(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("Cannot resolve local duneagent address: {e}"))?
        .collect();
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(match last_err {
        Some(e) => format!("Cannot connect to local duneagent ({host}:{port}): {e}"),
        None => format!("Cannot connect to local duneagent ({host}:{port})."),
    })
}

fn run_ws_loop(
    cmd_rx: Receiver<ClientCommand>,
    ev_tx: Sender<DaemonEventMsg>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let endpoint = match daemon_url() {
        Ok(e) => e,
        Err(msg) => {
            let _ = ev_tx.send(DaemonEventMsg::Disconnected(msg));
            wake();
            return;
        }
    };
    let stream = match connect_loopback(&endpoint.host, endpoint.port) {
        Ok(s) => s,
        Err(msg) => {
            let _ = ev_tx.send(DaemonEventMsg::Disconnected(msg));
            wake();
            return;
        }
    };
    // 禁止记录 endpoint.url，其中包含鉴权 token。
    let (mut socket, _) = match tungstenite::client::client(endpoint.url, stream) {
        Ok(pair) => pair,
        Err(_) => {
            let _ = ev_tx.send(DaemonEventMsg::Disconnected(format!(
                "WebSocket handshake failed ({}:{}).",
                endpoint.host, endpoint.port
            )));
            wake();
            return;
        }
    };
    let _ = socket.get_ref().set_read_timeout(Some(IO_POLL_TIMEOUT));
    let _ = ev_tx.send(DaemonEventMsg::Connected);
    wake();

    let disconnect_msg = 'ws: loop {
        // 先处理所有待发送指令。
        loop {
            match cmd_rx.try_recv() {
                Ok(ClientCommand::SendText(text)) => {
                    if let Err(err) = socket.send(Message::Text(text.into())) {
                        break 'ws format!("Dune send failed: {err}");
                    }
                }
                Ok(ClientCommand::Close) | Err(TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    return;
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        // 读取一帧消息（短超时避免阻塞写通道）。
        match socket.read() {
            Ok(Message::Text(text)) => {
                if let Some(msg) = parse_server_message(&text) {
                    let _ = ev_tx.send(msg);
                    wake();
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Close(frame)) => {
                let reason = frame.map_or_else(
                    || "Dune connection closed.".to_owned(),
                    |f| {
                        let code = f.code;
                        if code == CloseCode::Normal || f.reason.is_empty() {
                            format!("Dune connection closed (code {}).", u16::from(code))
                        } else {
                            format!(
                                "Dune connection closed (code {}): {}",
                                u16::from(code),
                                f.reason
                            )
                        }
                    },
                );
                break reason;
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(err) => {
                break format!("Dune connection closed: {err}");
            }
        }
    };

    let _ = ev_tx.send(DaemonEventMsg::Disconnected(disconnect_msg));
    wake();
}

fn parse_server_message(text: &str) -> Option<DaemonEventMsg> {
    let json = Json::parse(text)?;
    match json.get("type")?.as_str()? {
        "res" => {
            let id = json.get("id")?.as_str()?.to_owned();
            let ok = json.get("ok").and_then(Json::as_bool).unwrap_or(false);
            let result = if ok {
                Ok(json.get("data").cloned().unwrap_or(Json::Null))
            } else {
                Err(json
                    .get("error")
                    .and_then(Json::as_str)
                    .unwrap_or("Dune RPC failed.")
                    .to_owned())
            };
            Some(DaemonEventMsg::RpcResponse { id, result })
        }
        "event" => {
            let workspace_key = json
                .get("workspaceKey")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_owned();
            let agent_id = json
                .get("agentId")
                .and_then(Json::as_str)
                .and_then(AgentId::parse)
                .unwrap_or(AgentId::Agy);
            let ev_obj = json.get("event")?;
            let ev_type = ev_obj.get("type")?.as_str()?;
            let payload = ev_obj.get("payload").unwrap_or(&Json::Null);
            Some(DaemonEventMsg::Event {
                workspace_key,
                agent_id,
                event: DaemonEvent::from_json(ev_type, payload),
            })
        }
        _ => None,
    }
}
