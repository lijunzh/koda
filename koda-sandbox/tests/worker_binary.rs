//! The real `koda-fs-worker` binary over its stdin and stdout, outside the
//! sandbox: it answers, writes, and exits when its input ends.

use koda_sandbox::ipc::{Request, Response, read_message, write_message};
use std::process::Stdio;
use tokio::io::BufReader;
use tokio::process::Command;

#[tokio::test]
async fn the_worker_answers_writes_and_ends_with_its_input() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hello.txt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_koda-fs-worker"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let write = Request::Write {
        path: path.clone(),
        content: b"binary test".to_vec(),
    };
    for (request, expected) in [
        (Request::Ping, Response::Pong),
        (write, Response::Write { bytes_written: 11 }),
    ] {
        write_message(&mut stdin, &request).await.unwrap();
        let answer: Response = read_message(&mut stdout).await.unwrap().unwrap();
        assert_eq!(answer, expected);
    }
    assert_eq!(std::fs::read(&path).unwrap(), b"binary test");

    drop(stdin);
    // 30 s only bounds a hang.
    let status = tokio::time::timeout(std::time::Duration::from_secs(30), child.wait())
        .await
        .expect("the worker runs on")
        .unwrap();
    assert!(status.success(), "{status:?}");
}
