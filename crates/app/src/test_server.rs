//! A small web server on 127.0.0.1 for a unit test (plain HTTP is allowed only there, and only
//! with the test override of the policy).

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// An answer: path, body, and how many body bytes are sent before the connection closes.
#[derive(Clone)]
pub struct Route {
    pub path: &'static str,
    pub body: Vec<u8>,
    pub cut: Option<usize>,
    pub delay: Duration,
}

/// `path` answers with `body`.
pub fn route(path: &'static str, body: &[u8]) -> Route {
    Route {
        path,
        body: body.to_vec(),
        cut: None,
        delay: Duration::ZERO,
    }
}

/// Starts a server with these routes; its address, without a slash at the end.
pub fn start(routes: Vec<Route>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let routes = routes.clone();
            std::thread::spawn(move || serve(stream, &routes));
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn serve(stream: TcpStream, routes: &[Route]) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut stream = stream;
    let Some(route) = routes.iter().find(|r| r.path == path) else {
        let _ =
            stream.write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        route.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let body = route.cut.map_or(&route.body[..], |n| &route.body[..n]);
    // Half, a pause, the rest: a cancel can come in between.
    let (a, b) = body.split_at(body.len() / 2);
    let _ = stream.write_all(a);
    let _ = stream.flush();
    std::thread::sleep(route.delay);
    let _ = stream.write_all(b);
    let _ = stream.flush();
}
