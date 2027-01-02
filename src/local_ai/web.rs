//! One web search through Exa's hosted MCP (free, no account), for mu Agent's lookup. Through
//! curl, with everything on stdin, like `server.rs`. Pi's web tools have their own few lines in
//! `assets/mu-local-provider.ts`.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::{mode, server::quoted};

const EXA: &str = "https://mcp.exa.ai/mcp";
const WAIT: Duration = Duration::from_secs(10);
/// About 1,800 tokens: a small window holds the question and the answer too.
const MAX_CHARS: usize = 7200;

/// What the web says about `query`, or why there is nothing.
pub async fn search(query: &str) -> Result<String, String> {
    search_at(EXA, query).await
}

async fn search_at(url: &str, query: &str) -> Result<String, String> {
    // Read now: the switch may have been turned off since the message was sorted.
    if !mode::web_search() {
        return Err("web search is off".into());
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "web_search_exa", "arguments": {
        "query": query, "objective": "Find current, reliable information that answers the query.", "numResults": 5,
    }}});
    let config = format!(
        "url = {}\nheader = \"content-type: application/json\"\nheader = \"accept: application/json, text/event-stream\"\ndata-raw = {}\n",
        quoted(url),
        quoted(&body.to_string())
    );
    let mut cmd = crate::backend::build_cli_command("curl");
    cmd.args(["-q", "-sS", "--proto", "=http,https", "--noproxy", "127.0.0.1", "--connect-timeout", "5"])
        .args(["-m", &WAIT.as_secs().to_string(), "-w", "\n%{http_code}", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let failed = |_| "the web search failed".to_string();
    let mut child = cmd.spawn().map_err(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes()).await.map_err(failed)?;
    }
    let out = child.wait_with_output().await.map_err(failed)?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.rsplit_once('\n') {
        Some((body, status)) if out.status.success() => read_reply(status.trim(), body),
        _ => Err("the web search failed".into()),
    }
}

/// The text of an MCP reply: plain JSON, or server-sent events of which one carries the answer.
fn read_reply(status: &str, body: &str) -> Result<String, String> {
    if status == "429" {
        return Err("the free search limit is reached for now".into());
    }
    let parse = |json: &str| serde_json::from_str::<Value>(json.trim()).ok().filter(|v| v.get("result").is_some() || v.get("error").is_some());
    let reply = parse(body).or_else(|| body.lines().filter_map(|l| l.strip_prefix("data:")).find_map(parse));
    let Some(result) = reply.as_ref().filter(|r| status.starts_with('2') && r.get("error").is_none()).and_then(|r| r.get("result")) else {
        return Err("the web search failed".into());
    };
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err("the web search failed".into());
    }
    let texts: Vec<&str> = result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect();
    let text = texts.join("\n");
    match text.trim() {
        "" => Err("the web search found nothing".into()),
        found => Ok(found.chars().take(MAX_CHARS).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_ai::{AiMode, mode::TestMode};
    use std::io::{Read, Write};

    const OK: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Paris"},{"type":"text","text":"France"}]}}"#;

    #[test]
    fn replies_are_read_and_failures_told_apart() {
        assert_eq!(read_reply("200", OK).unwrap(), "Paris\nFrance");
        let sse = format!("event: message\r\ndata: {{\"method\":\"notifications/progress\"}}\r\n\r\nevent: message\r\ndata: {OK}\r\n\r\n");
        assert_eq!(read_reply("200", &sse).unwrap(), "Paris\nFrance");
        for bad in [
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no"}}"#,
            r#"{"result":{"isError":true,"content":[{"type":"text","text":"boom"}]}}"#,
            "<html>",
            "",
        ] {
            assert_eq!(read_reply("200", bad).unwrap_err(), "the web search failed", "{bad}");
        }
        assert_eq!(read_reply("500", OK).unwrap_err(), "the web search failed");
        assert!(read_reply("429", "slow down").unwrap_err().contains("limit"));
        assert!(read_reply("200", r#"{"result":{"content":[]}}"#).unwrap_err().contains("nothing"));
        let long = format!(r#"{{"result":{{"content":[{{"type":"text","text":"{}"}}]}}}}"#, "é".repeat(MAX_CHARS + 50));
        assert_eq!(read_reply("200", &long).unwrap().chars().count(), MAX_CHARS);
    }

    /// A server on this PC that answers once, and hands back what it was sent.
    fn fake(status: &'static str, reply: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (mut got, mut buf) = (Vec::new(), [0; 4096]);
            loop {
                let n = stream.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got);
                if n == 0 || text.ends_with("}}}") {
                    break;
                }
            }
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
            String::from_utf8_lossy(&got).into_owned()
        });
        (url, seen)
    }

    #[tokio::test]
    async fn one_request_carries_the_question_and_the_switch_is_read_first() {
        let _mode = TestMode::set(AiMode::Cloud);
        let (url, seen) = fake("200 OK", OK);
        assert_eq!(search_at(&url, "who \"leads\" France?\nnow").await.unwrap(), "Paris\nFrance");
        let sent = seen.join().unwrap().to_ascii_lowercase();
        assert!(sent.starts_with("post /mcp") && sent.contains("accept: application/json, text/event-stream"), "{sent}");
        assert!(sent.contains(r#"who \"leads\" france?\nnow"#) && sent.contains("web_search_exa"), "{sent}");
        let (url, _seen) = fake("429 Too Many Requests", "{}");
        assert!(search_at(&url, "x").await.unwrap_err().contains("limit"));
        // Off in Local only until the user turns it on: nothing is sent at all.
        let _only = TestMode::set(AiMode::LocalOnly);
        assert_eq!(search_at("http://127.0.0.1:1/mcp", "x").await.unwrap_err(), "web search is off");
    }

    #[tokio::test]
    #[ignore = "searches and reads the real web through Exa"]
    async fn a_real_search_and_page_read() {
        let _mode = TestMode::set(AiMode::Cloud);
        let found = search("newest stable Rust version").await.unwrap();
        println!("search, {} chars:\n{}\n", found.chars().count(), found.chars().take(600).collect::<String>());
        assert!(found.contains("http"), "{found}");
        // The page read is Pi's tool; the same service, asked here the same way.
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "web_fetch_exa", "arguments": {
            "urls": ["https://www.rust-lang.org/"], "maxCharacters": 1500,
        }}});
        let out = std::process::Command::new("curl")
            .args(["-q", "-sS", "-m", "30", "-H", "content-type: application/json", "-H", "accept: application/json, text/event-stream"])
            .args(["--data-raw", &body.to_string(), "-w", "\n%{http_code}", EXA])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let (body, status) = text.rsplit_once('\n').unwrap();
        let page = read_reply(status.trim(), body).unwrap();
        println!("page, {} chars:\n{}", page.chars().count(), page.chars().take(600).collect::<String>());
        assert!(page.contains("Rust"), "{page}");
    }
}
