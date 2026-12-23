//! Answer an MCP request even when its handler panics, and drop the work nobody waits for.
//!
//! rmcp runs every request on its own task and sends the reply at the end of it. A panic would
//! end that task alone, and the client would wait for ever for an answer that never comes.

use futures::FutureExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams, ServerConfig,
    Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use std::io;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, ReadBuf, Stdin, Stdout};

/// A server that only offers tools, which are the part that reads foreign content.
pub struct Guarded<S>(pub S);

impl<S: ServerHandler> ServerHandler for Guarded<S> {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let cancelled = context.ct.clone();
        let error = |message| Err(ErrorData::internal_error(message, None));
        tokio::select! {
            answer = AssertUnwindSafe(self.0.call_tool(request, context)).catch_unwind() => {
                answer.unwrap_or_else(|_| {
                    error("internal error, the call was abandoned; the server is still running")
                })
            }
            // rmcp only sets this token. Leaving here drops the call, its downloads and its PDFs.
            () = cancelled.cancelled() => error("the call was cancelled"),
        }
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.0.list_tools(request, context).await
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0.get_tool(name)
    }

    fn get_info(&self) -> ServerConfig {
        self.0.get_info()
    }
}

/// Standard streams for a server. When the client closes the input it is leaving, and a PDF
/// still being read would only delay the exit.
pub fn stdio() -> (Input, Stdout) {
    (Input(tokio::io::stdin()), tokio::io::stdout())
}

pub struct Input(Stdin);

impl AsyncRead for Input {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let room = buf.remaining();
        let read = Pin::new(&mut self.0).poll_read(cx, buf);
        if read.is_ready() && room > 0 && buf.remaining() == room {
            pirgano_fetch::pdf::stop_all();
        }
        read
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::ServiceExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    struct Broken;
    impl ServerHandler for Broken {
        async fn call_tool(
            &self,
            _: CallToolRequestParams,
            _: RequestContext<RoleServer>,
        ) -> Result<CallToolResponse, ErrorData> {
            panic!("a tool panicked")
        }
    }

    #[tokio::test]
    async fn a_panicking_tool_still_answers() {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            Guarded(Broken)
                .serve(theirs)
                .await?
                .waiting()
                .await
                .map_err(anyhow::Error::from)
        });
        let (read, mut write) = tokio::io::split(ours);
        let mut lines = BufReader::new(read).lines();
        write
            .write_all(
                br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"x","arguments":{}}}
{"jsonrpc":"2.0","id":3,"method":"ping"}
"#,
            )
            .await
            .unwrap();
        let mut seen = Vec::new();
        while seen.len() < 3 {
            let line = tokio::time::timeout(std::time::Duration::from_secs(10), lines.next_line());
            let line = line.await.expect("an answer").unwrap().unwrap();
            let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
            seen.push((reply["id"].as_u64(), reply.get("error").is_some()));
        }
        seen.sort();
        assert_eq!(seen, [(Some(1), false), (Some(2), true), (Some(3), false)]);
    }
}
