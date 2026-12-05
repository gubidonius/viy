//! The relay Claude Code starts as its one MCP server (kb d206): it joins
//! Claude Code's stdio to the route's socket and carries the bytes both
//! ways, nothing more. The MCP server itself is the route's
//! ([`crate::process`]).

use std::io;
use std::path::Path;

use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixStream;

/// Carries `input` to the socket at `socket` and the socket to `output`,
/// until either side ends.
pub async fn relay(
    socket: &Path,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let stream = UnixStream::connect(socket).await?;
    let (mut from, mut to) = stream.into_split();
    let up = async {
        tokio::io::copy(&mut input, &mut to).await?;
        to.shutdown().await
    };
    let down = async {
        tokio::io::copy(&mut from, &mut output).await?;
        output.flush().await
    };
    tokio::select! {
        r = up => r,
        r = down => r,
    }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
