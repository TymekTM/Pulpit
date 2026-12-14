//! HTTP transport seam (`UreqTransport` + `FakeTransport`).

use std::io::Read as _;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("transport: {0}")]
pub struct TransportError(pub String);

pub trait Transport: Send + Sync {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError>;
}

impl<T: Transport + ?Sized> Transport for Arc<T> {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        (**self).send(req)
    }
}

#[derive(Debug)]
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    pub fn new() -> Self {
        Self {
            agent: pulpit_db::http_agent(std::time::Duration::from_secs(30), false),
        }
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for UreqTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        macro_rules! hdrs {
            ($b:expr) => {{
                let mut b = $b;
                for (k, v) in &req.headers {
                    b = b.header(k, v);
                }
                b
            }};
        }
        let resp = match req.method {
            Method::Get => hdrs!(self.agent.get(&req.url)).call(),
            Method::Delete => hdrs!(self.agent.delete(&req.url)).call(),
            Method::Post | Method::Put => {
                let b = hdrs!(if req.method == Method::Post {
                    self.agent.post(&req.url)
                } else {
                    self.agent.put(&req.url)
                });
                match &req.body {
                    Some(v) => b.send(v.as_slice()),
                    None => b.send_empty(),
                }
            }
        }
        .map_err(|e| TransportError(format!("{} {e}", req.method.as_str())))?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().into(), v.to_str().unwrap_or_default().into()))
            .collect();
        let mut body = Vec::new();
        resp.into_body()
            .into_reader()
            .read_to_end(&mut body)
            .map_err(|e| TransportError(format!("body: {e}")))?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

#[derive(Default)]
pub struct FakeTransport {
    requests: Mutex<Vec<HttpRequest>>,
    responses: Mutex<Vec<HttpResponse>>,
}

impl FakeTransport {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&self, resp: HttpResponse) -> &Self {
        self.responses.lock().unwrap().push(resp);
        self
    }
    pub fn push_json(&self, status: u16, body: serde_json::Value) -> &Self {
        self.push(HttpResponse {
            status,
            headers: vec![],
            body: serde_json::to_vec(&body).unwrap(),
        })
    }
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
    pub fn last_url(&self) -> String {
        self.requests()
            .last()
            .expect("a request was made")
            .url
            .clone()
    }
}

impl Transport for FakeTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests.lock().unwrap().push(req.clone());
        let mut q = self.responses.lock().unwrap();
        if q.is_empty() {
            return Err(TransportError("no scripted response".into()));
        }
        Ok(q.remove(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    type Seen = (String, Vec<(String, String)>, Vec<u8>);

    fn one_shot(reply: &'static str) -> (String, std::thread::JoinHandle<Seen>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut req_line, mut headers) = (String::new(), Vec::<(String, String)>::new());
            r.read_line(&mut req_line).unwrap();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let t = line.trim_end();
                if t.is_empty() {
                    break;
                }
                let (k, v) = t.split_once(':').unwrap();
                headers.push((k.trim().to_ascii_lowercase(), v.trim().into()));
            }
            let len: usize = headers
                .iter()
                .find(|(k, _)| k == "content-length")
                .map_or(0, |(_, v)| v.parse().unwrap());
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            s.write_all(reply.as_bytes()).unwrap();
            (req_line.trim_end().into(), headers, body)
        });
        (format!("http://{addr}"), h)
    }

    #[test]
    fn response_helpers_and_ureq_transport() {
        let r = HttpResponse {
            status: 429,
            headers: vec![("Retry-After".into(), "3".into())],
            body: br#"{"a":1}"#.into(),
        };
        assert_eq!(
            (r.header("retry-after"), r.header("x"), r.json()),
            (Some("3"), None, Some(serde_json::json!({"a": 1})))
        );
        assert!(HttpResponse {
            status: 204,
            headers: vec![],
            body: vec![]
        }
        .json()
        .is_none());

        let (base, srv) = one_shot("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}");
        let req = HttpRequest {
            method: Method::Put,
            url: format!("{base}/v1/vol"),
            headers: vec![("Authorization".into(), "Bearer tok".into())],
            body: Some(b"{}".into()),
        };
        let resp = UreqTransport::new().send(&req).unwrap();
        assert_eq!(
            (resp.status, resp.header("content-type")),
            (200, Some("application/json"))
        );
        let (line, hdrs, body) = srv.join().unwrap();
        assert!(
            line == "PUT /v1/vol HTTP/1.1"
                && body == b"{}"
                && hdrs
                    .iter()
                    .any(|(k, v)| k == "authorization" && v == "Bearer tok")
        );

        for (m, rep, code) in [
            (Method::Get, "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", 429),
            (Method::Post, "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n", 204),
            (Method::Delete, "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n", 204),
        ] {
            let (base, srv) = one_shot(rep);
            let req = HttpRequest { method: m, url: format!("{base}/p"), headers: vec![], body: None };
            assert_eq!(UreqTransport::default().send(&req).unwrap().status, code);
            assert!(srv.join().unwrap().0.starts_with(m.as_str()));
        }
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let req = HttpRequest {
            method: Method::Get,
            url: format!("http://127.0.0.1:{port}/"),
            headers: vec![],
            body: None,
        };
        assert!(UreqTransport::new()
            .send(&req)
            .unwrap_err()
            .0
            .starts_with("GET "));
    }
}
