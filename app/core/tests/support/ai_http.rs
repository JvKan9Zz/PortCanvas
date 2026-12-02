use anyhow::Result;
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

pub(crate) async fn serve(
    listener: &TcpListener,
    status: &str,
    parts: Vec<Vec<u8>>,
) -> Result<(String, Value)> {
    let (stream, _) = listener.accept().await?;
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    let mut headers = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        read.read_line(&mut line).await?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse()?;
        }
        headers.push_str(&line);
    }
    let mut body = vec![0; length];
    read.read_exact(&mut body).await?;
    let length: usize = parts.iter().map(Vec::len).sum();
    write
        .write_all(
            format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    for part in parts {
        write.write_all(&part).await?;
        tokio::task::yield_now().await;
    }
    Ok((
        headers,
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body)?
        },
    ))
}
