//! A connection ends when Sidelight closes it, whatever programs it has started. On Windows a program started while one
//! is open would otherwise hold it too: open for as long as that program runs, then reset, and an unread message lost.

use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tokio::io::AsyncWriteExt;

const LAST: &str = "the last message";

/// A program that runs until its input closes.
fn program() -> Child {
    let name = if cfg!(windows) { "sort" } else { "cat" };
    let mut program = Command::new(name);
    program.stdin(Stdio::piped()).stdout(Stdio::null());
    program.spawn().unwrap()
}

fn end(mut program: Child) {
    drop(program.stdin.take());
    program.wait().unwrap();
}

/// What the other end reads once Sidelight has said its last message and hung up, a program having started before that.
async fn heard(connects: bool, ends_first: bool) -> std::io::Result<String> {
    let here = SocketAddr::from(([127, 0, 0, 1], 0));
    let (mut ours, mut theirs) = if connects {
        let listener = std::net::TcpListener::bind(here)?;
        let ours = tokio::net::TcpStream::connect(listener.local_addr()?).await?;
        (ours, listener.accept()?.0)
    } else {
        let listener = tokio::net::TcpListener::bind(here).await?;
        let theirs = TcpStream::connect(listener.local_addr()?)?;
        (listener.accept().await?.0, theirs)
    };
    let program = program();
    ours.write_all(LAST.as_bytes()).await?;
    drop(ours);
    theirs.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut heard = String::new();
    if ends_first {
        end(program);
        theirs.read_to_string(&mut heard)?;
    } else {
        let read = theirs.read_to_string(&mut heard);
        end(program);
        read?;
    }
    Ok(heard)
}

#[tokio::test]
async fn the_last_message_arrives_and_the_connection_ends() {
    let mut wrong = Vec::new();
    for connects in [false, true] {
        for ends_first in [false, true] {
            let heard = heard(connects, ends_first).await;
            if !matches!(&heard, Ok(words) if words == LAST) {
                wrong.push((connects, ends_first, heard));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "(connects, program ends first): {wrong:?}"
    );
}

#[tokio::test]
async fn a_closed_port_is_free_again() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let program = program();
    drop(listener);
    let answered = TcpStream::connect_timeout(&address, Duration::from_secs(3)).is_ok();
    end(program);
    assert!(!answered, "the program started still listens on it");
}
