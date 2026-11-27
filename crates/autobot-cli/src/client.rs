use autobot_protocol::rpc::{encode_rpc_line, RpcRequest, RpcResponse, MAX_RPC_LINE_BYTES};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn default_socket_path() -> PathBuf {
    if let Ok(custom) = std::env::var("AUTOBOT_SOCKET") {
        return PathBuf::from(custom);
    }
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(runtime_dir).join("autobot").join("autobot.sock")
}

pub fn call_rpc(
    socket_path: &Path,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let mut stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "Could not connect to autobotd at {}: {e}. Is `autobotd` running?",
            socket_path.display()
        )
    })?;

    let req = RpcRequest::new(Uuid::new_v4().to_string(), method, params);
    let line = encode_rpc_line(&req).map_err(|e| e.to_string())?;
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("RPC write failed: {e}"))?;
    stream.flush().map_err(|e| format!("RPC flush failed: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let n = reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("RPC read failed: {e}"))?;
    if n == 0 {
        return Err("autobotd closed connection without response".to_string());
    }
    if n > MAX_RPC_LINE_BYTES {
        return Err("RPC response exceeded 1 MiB safety cap".to_string());
    }

    let resp: RpcResponse =
        serde_json::from_str(resp_line.trim()).map_err(|e| format!("Invalid RPC response: {e}"))?;
    if let Some(err) = resp.error {
        let code = err
            .data
            .as_ref()
            .map(|d| format!("{:?}", d.code))
            .unwrap_or_else(|| err.code.to_string());
        let detail = err
            .data
            .and_then(|d| d.detail)
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        return Err(format!("[{code}] {}{detail}", err.message));
    }
    resp.result
        .ok_or_else(|| "Empty RPC response result".to_string())
}
