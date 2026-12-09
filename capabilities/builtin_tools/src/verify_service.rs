//! `verify_service`: lets an agent check, for itself, that a service it started is really running and answering, without opening the
//! network to it.
//!
//! The sandbox may stop the agent's own shell from reaching `localhost`, so a launched server could never be confirmed. This tool does
//! the check on the host's side and only for the machine itself: the address must be `localhost` or a loopback address (127.0.0.0/8,
//! `::1`) after resolution, redirects are not followed, the answer is cut at 16 KiB, every wait is bounded, and nothing it returns can be
//! used to reach another machine. External addresses are refused; they are a different capability that goes through approval.
//!
//! It reports each fact separately (process, port, HTTP status, expectation) and a final `result`: `VERIFIED` only when every check that
//! was asked for passed; `UNVERIFIED` otherwise, with what failed. A process that merely started is never reported as working.

use crate::{file_tool_platforms, platform_adapter, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const MAX_BODY: usize = 16 * 1024;
pub const MAX_TIMEOUT_MS: u64 = 10_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 3_000;

pub struct VerifyServiceTool {
    spec: ToolSpec,
}

impl Default for VerifyServiceTool {
    fn default() -> Self {
        Self::new()
    }
}

impl VerifyServiceTool {
    pub fn new() -> VerifyServiceTool {
        VerifyServiceTool {
            spec: ToolSpec {
                id: "verify_service".into(),
                name: "Verify local service".into(),
                description: "Check that a service you started on this machine is running and answering: process alive, port listening, HTTP status and content. Loopback only (localhost, 127.0.0.1, ::1). Read-only.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","additionalProperties":false,"required":["port"],"properties":{"host":{"type":"string","maxLength":64},"port":{"type":"integer","minimum":1,"maximum":65535},"pid":{"type":"integer","minimum":1},"http":{"type":"boolean"},"path":{"type":"string","maxLength":512},"expect_status":{"type":"integer","minimum":100,"maximum":599},"expect_body_contains":{"type":"string","maxLength":200},"timeout_ms":{"type":"integer","minimum":100,"maximum":10000}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(25),
                classification: Classification::READ_ONLY,
            },
        }
    }
}

/// The addresses `host` resolves to when ALL of them are loopback; None when any is not (or it does not resolve).
pub fn loopback_addrs(host: &str, port: u16) -> Option<Vec<SocketAddr>> {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = if let Ok(ip) = h.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else if h.eq_ignore_ascii_case("localhost") {
        (h, port).to_socket_addrs().ok()?.collect()
    } else {
        return None;
    };
    if addrs.is_empty() || !addrs.iter().all(|a| a.ip().is_loopback()) {
        return None;
    }
    Some(addrs)
}

fn valid_path(p: &str) -> bool {
    p.starts_with('/') && p.chars().all(|c| c.is_ascii_graphic()) && !p.contains("..")
}

fn http_get(addr: SocketAddr, host_header: &str, path: &str, timeout: Duration) -> Result<(u16, String, String), String> {
    let deadline = Instant::now() + timeout;
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("connect: {}", e))?;
    let left = |d: Instant| d.saturating_duration_since(Instant::now()).max(Duration::from_millis(50));
    let _ = s.set_write_timeout(Some(left(deadline)));
    s.write_all(format!("GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: nexdra-verify\r\nAccept: */*\r\n\r\n", path, host_header).as_bytes()).map_err(|e| format!("send: {}", e))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if Instant::now() >= deadline {
            if buf.is_empty() {
                return Err("timed out waiting for a response".into());
            }
            break;
        }
        let _ = s.set_read_timeout(Some(left(deadline)));
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_BODY + 8192 {
                    break;
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if buf.is_empty() {
                    return Err("timed out waiting for a response".into());
                }
                break;
            }
            Err(e) => return Err(format!("read: {}", e)),
        }
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status_line = head.lines().next().unwrap_or("");
    let code: u16 = status_line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| format!("not an HTTP response: {}", status_line.chars().take(60).collect::<String>()))?;
    let headers: String = head.lines().skip(1).take(30).collect::<Vec<_>>().join("\n");
    let mut body = body.to_string();
    if body.len() > MAX_BODY {
        let mut cut = MAX_BODY;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
    }
    Ok((code, headers, body))
}

impl Tool for VerifyServiceTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/verify_service.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, _ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let port = input.get("port").and_then(|p| p.as_i64()).filter(|p| (1..=65535).contains(p)).ok_or_else(|| ToolError::Failed("port must be 1 to 65535".into()))? as u16;
        let host = input.get("host").and_then(|h| h.as_str()).unwrap_or("127.0.0.1");
        let Some(addrs) = loopback_addrs(host, port) else {
            return Ok(Value::obj()
                .with("status", Value::str("refused"))
                .with("result", Value::str("UNVERIFIED"))
                .with("message", Value::str("Only this machine can be checked here (localhost, 127.0.0.1, ::1). An external address needs its own approval and is not what this tool is for.")));
        };
        let timeout = Duration::from_millis(input.get("timeout_ms").and_then(|t| t.as_i64()).unwrap_or(DEFAULT_TIMEOUT_MS as i64).clamp(100, MAX_TIMEOUT_MS as i64) as u64);
        let want_http = input.get("http").and_then(|b| b.as_bool()).unwrap_or(true);
        let mut failed: Vec<String> = Vec::new();
        let mut out = Value::obj().with("status", Value::str("ok")).with("host", Value::str(host)).with("port", Value::Num(port as f64));

        // 1. the process, when the agent recorded its id
        if let Some(pid) = input.get("pid").and_then(|p| p.as_i64()) {
            let alive = platform_adapter::pid_alive(pid as u32);
            out = out.with(
                "process",
                Value::str(match alive {
                    Some(true) => "running",
                    Some(false) => "not running",
                    None => "unknown on this system",
                }),
            );
            if alive == Some(false) {
                failed.push("the process is not running (it exited or crashed)".into());
            }
        }
        // 2. the port
        let started = Instant::now();
        let listening = addrs.iter().find_map(|a| TcpStream::connect_timeout(a, timeout).ok().map(|_| *a));
        out = out.with("port_state", Value::str(if listening.is_some() { "listening" } else { "not listening" }));
        let Some(addr) = listening else {
            failed.push("nothing is listening on that port (not started yet, wrong port, or it exited)".into());
            return Ok(out.with("result", Value::str("UNVERIFIED")).with("failed", Value::Arr(failed.iter().map(|f| Value::str(f)).collect())));
        };
        // 3. HTTP
        if want_http {
            let path = input.get("path").and_then(|p| p.as_str()).unwrap_or("/");
            if !valid_path(path) {
                return Err(ToolError::Failed("path must start with / and contain only printable characters, no ..".into()));
            }
            let left = timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(300));
            match http_get(addr, &format!("{}:{}", host, port), path, left) {
                Ok((code, headers, body)) => {
                    out = out
                        .with("http_status", Value::Num(code as f64))
                        .with("headers", Value::str(&headers))
                        .with("body_preview", Value::str(&body.chars().take(2000).collect::<String>()))
                        .with("body_bytes_seen", Value::Num(body.len() as f64));
                    if let Some(want) = input.get("expect_status").and_then(|s| s.as_i64()) {
                        if want != code as i64 {
                            failed.push(format!("expected HTTP {} but got {}", want, code));
                        }
                    } else if !(200..400).contains(&code) {
                        failed.push(format!("HTTP {} is not a success status", code));
                    }
                    if let Some(needle) = input.get("expect_body_contains").and_then(|s| s.as_str()) {
                        if !body.contains(needle) {
                            failed.push("the response does not contain the expected text".into());
                        }
                    }
                }
                Err(e) => {
                    out = out.with("http_status", Value::Null);
                    failed.push(format!("the port is open but the service did not answer HTTP: {}", e));
                }
            }
        }
        let verified = failed.is_empty();
        Ok(out
            .with("result", Value::str(if verified { "VERIFIED" } else { "UNVERIFIED" }))
            .with("failed", Value::Arr(failed.iter().map(|f| Value::str(f)).collect()))
            .with("elapsed_ms", Value::Num(started.elapsed().as_millis() as f64)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_addresses_are_accepted_and_names_must_resolve_only_to_loopback() {
        for ok in ["127.0.0.1", "localhost", "::1", "[::1]", "127.5.5.5", "LOCALHOST"] {
            assert!(loopback_addrs(ok, 80).is_some(), "{}", ok);
        }
        for bad in ["8.8.8.8", "example.com", "192.168.1.5", "10.0.0.1", "0.0.0.0", "169.254.169.254", "127.0.0.1.evil.com", "", "::ffff:8.8.8.8"] {
            assert!(loopback_addrs(bad, 80).is_none(), "{} must be refused", bad);
        }
    }

    #[test]
    fn the_tool_has_a_valid_skill() {
        let t = VerifyServiceTool::new();
        nexdra_tool_runtime::catalog::check_skill(t.spec(), &t.skill().expect("a skill")).unwrap();
    }
}
