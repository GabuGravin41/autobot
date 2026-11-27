use autobot_protocol::rpc::MAX_NATIVE_MSG_BYTES;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;

/// Chrome Native Messaging stdio bridge:
/// Translates Chrome's 4-byte native-endian length-prefixed JSON frames on stdin/stdout
/// to/from `autobotd`'s newline-delimited Unix socket stream.
/// Diagnostics go ONLY to stderr; stdout is strictly protocol-framed.
pub fn run_native_host(socket_path: &Path, allowed_origin: Option<&str>, caller_args: &[String]) -> Result<(), String> {
    // Optional origin check against Chrome's argv[1] extension origin
    if let Some(expected) = allowed_origin {
        let matched = caller_args.iter().any(|a| a == expected);
        if !matched {
            return Err(format!(
                "Caller origin did not match allowed Chrome extension origin '{expected}'"
            ));
        }
    }

    let mut stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "native-host failed to connect to autobotd at {}: {e}",
            socket_path.display()
        )
    })?;

    // Announce persistent Chrome native-host bridge mode to daemon
    stream
        .write_all(b"{\"bridge\":\"chrome_native_host\"}\n")
        .map_err(|e| format!("bridge handshake write failed: {e}"))?;
    stream.flush().map_err(|e| e.to_string())?;

    let read_stream = stream.try_clone().map_err(|e| e.to_string())?;

    // Thread 1: Unix socket (daemon) -> stdout (Chrome Native Messaging 4-byte frame)
    let daemon_to_chrome = thread::spawn(move || {
        let mut reader = BufReader::new(read_stream);
        let mut stdout = io::stdout().lock();
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let payload = line.trim().as_bytes();
                    if payload.is_empty() {
                        continue;
                    }
                    if payload.len() > MAX_NATIVE_MSG_BYTES {
                        eprintln!(
                            "autobot native-host: dropping oversized daemon frame ({} bytes)",
                            payload.len()
                        );
                        continue;
                    }
                    let len_bytes = (payload.len() as u32).to_ne_bytes();
                    if stdout.write_all(&len_bytes).is_err()
                        || stdout.write_all(payload).is_err()
                        || stdout.flush().is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    // Main thread: stdin (Chrome Native Messaging 4-byte frame) -> Unix socket (daemon)
    let mut stdin = io::stdin().lock();
    let mut len_buf = [0u8; 4];
    loop {
        if stdin.read_exact(&mut len_buf).is_err() {
            break;
        }
        let msg_len = u32::from_ne_bytes(len_buf) as usize;
        if msg_len == 0 || msg_len > MAX_NATIVE_MSG_BYTES {
            eprintln!(
                "autobot native-host: rejecting frame of invalid length {msg_len} (cap={MAX_NATIVE_MSG_BYTES})"
            );
            break;
        }
        let mut payload = vec![0u8; msg_len];
        if stdin.read_exact(&mut payload).is_err() {
            break;
        }
        // Validate UTF-8 JSON before forwarding
        let Ok(txt) = std::str::from_utf8(&payload) else {
            eprintln!("autobot native-host: dropping non-UTF8 frame");
            continue;
        };
        if serde_json::from_str::<serde_json::Value>(txt).is_err() {
            eprintln!("autobot native-host: dropping invalid JSON frame");
            continue;
        }
        if stream.write_all(txt.as_bytes()).is_err()
            || stream.write_all(b"\n").is_err()
            || stream.flush().is_err()
        {
            break;
        }
    }

    let _ = stream.shutdown(std::net::Shutdown::Both);
    let _ = daemon_to_chrome.join();
    Ok(())
}
