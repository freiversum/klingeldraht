//! The printer, as CUPS talks to it.

use klingeldraht_fax::printer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

async fn post(port: u16, host: &str, kind: &str, body: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST /ipp/print HTTP/1.1\r\nHost: {host}\r\nContent-Type: {kind}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    answer
}

fn request(operation: u8, title: &str, document: &[u8]) -> Vec<u8> {
    let mut body = vec![1, 1, 0, operation, 0, 0, 0, 9, 0x01, 0x42, 0, 8];
    body.extend(b"job-name");
    body.extend((title.len() as u16).to_be_bytes());
    body.extend(title.as_bytes());
    body.push(0x03);
    body.extend(document);
    body
}

#[tokio::test]
async fn prints() {
    let folder = std::env::temp_dir().join(format!("kld-printer-{}", std::process::id()));
    let listener = printer::listen(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, mut jobs) = mpsc::channel(4);
    tokio::spawn(printer::serve(listener, folder.clone(), sender));

    let ipp = "application/ipp";
    let job = request(2, "Mietvertrag März", b"%PDF-1.4 ...");
    let answer = post(port, "localhost:631", ipp, &job).await;
    // Version, status and number of the answer.
    let ok = [1, 1, 0, 0, 0, 0, 0, 9];
    assert!(answer.windows(8).any(|w| w == ok), "{answer:?}");
    let print = jobs.recv().await.unwrap();
    assert_eq!(print.title, "Mietvertrag März");
    assert!(std::fs::read(&print.file).unwrap().starts_with(b"%PDF"));

    // A web page can send this kind, or point its own name to this computer.
    let page = post(port, "localhost", "text/plain", &job).await;
    assert!(page.starts_with(b"HTTP/1.1 415"));
    let page = post(port, "example.org", ipp, &job).await;
    assert!(page.starts_with(b"HTTP/1.1 403"));
    let text = post(port, "localhost", ipp, &request(2, "x", b"hello")).await;
    assert!(text.windows(4).any(|w| w == [1, 1, 0x04, 0x0a]));
    let broken = post(port, "localhost", ipp, &[1, 1, 0, 2, 0, 0]).await;
    assert!(broken.starts_with(b"HTTP/1.1 400"));
    assert!(jobs.try_recv().is_err());
    std::fs::remove_dir_all(folder).unwrap();
}
