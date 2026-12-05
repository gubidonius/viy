use pretty_assertions::assert_eq;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncReadExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use tokio::net::UnixListener;
use viy_testkit::scratch::ScratchDir;

use super::*;

/// The relay carries Claude Code's lines to the socket and the answers
/// back, and ends when Claude Code closes its side.
#[tokio::test]
async fn the_relay_carries_both_ways() {
    let scratch = ScratchDir::new("claude-relay").unwrap();
    let socket = scratch.path().join("s.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            write
                .write_all(format!("got {line}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let (mut claude_out, relay_in) = tokio::io::duplex(1024);
    let (relay_out, mut claude_in) = tokio::io::duplex(1024);
    let relaying = tokio::spawn({
        let socket = socket.clone();
        async move { relay(&socket, relay_in, relay_out).await }
    });
    claude_out.write_all(b"one\ntwo\n").await.unwrap();
    let mut got = vec![0; "got one\ngot two\n".len()];
    claude_in.read_exact(&mut got).await.unwrap();
    assert_eq!(String::from_utf8(got).unwrap(), "got one\ngot two\n");
    drop(claude_out);
    relaying.await.unwrap().unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn no_socket_is_an_error() {
    let (_, input) = tokio::io::duplex(8);
    let (output, _) = tokio::io::duplex(8);
    assert!(
        relay(Path::new("/nonexistent/s.sock"), input, output)
            .await
            .is_err()
    );
}
