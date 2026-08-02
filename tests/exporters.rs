use easy_init_newrelic_opentelemetry::NewRelicSubscriberInitializer;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct RecordedRequest {
    path: String,
    headers: String,
    body: Vec<u8>,
}

struct MockHttpServer {
    endpoint: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockHttpServer {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock HTTP server");
        listener
            .set_nonblocking(true)
            .expect("configure mock HTTP server");
        let endpoint = format!("http://{}", listener.local_addr().expect("server address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let thread_requests = Arc::clone(&requests);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !thread_stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if let Ok(request) = read_request(&mut stream) {
                            thread_requests.lock().expect("request lock").push(request);
                            let _ = write_response(&mut stream);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });

        Self {
            endpoint,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn endpoint(&self) -> &str {
        &self.endpoint
    }

    fn wait_for_paths(&self, expected_paths: &[&str]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let requests = self.requests.lock().expect("request lock");
            if expected_paths
                .iter()
                .all(|expected| requests.iter().any(|request| request.path == *expected))
            {
                return;
            }
            let received_paths: Vec<_> = requests
                .iter()
                .map(|request| request.path.clone())
                .collect();
            drop(requests);

            assert!(
                Instant::now() < deadline,
                "expected OTLP paths {expected_paths:?}, received {received_paths:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("request lock").clone()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("mock HTTP server thread");
        }
    }
}

fn read_request(stream: &mut TcpStream) -> io::Result<RecordedRequest> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = Vec::new();
    let header_end = loop {
        let mut chunk = [0; 4096];
        let bytes_read = stream.read(&mut chunk)?;
        if bytes_read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "request ended before headers were complete",
            ));
        }
        request.extend_from_slice(&chunk[..bytes_read]);
        if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
    };

    let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
    let body_start = header_end + 4;
    let content_length = header_value(&headers, "content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let request_end = body_start + content_length;

    while request.len() < request_end {
        let mut chunk = [0; 4096];
        let bytes_read = stream.read(&mut chunk)?;
        if bytes_read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "request ended before body was complete",
            ));
        }
        request.extend_from_slice(&chunk[..bytes_read]);
    }

    let path = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request path"))?
        .to_owned();

    Ok(RecordedRequest {
        path,
        headers,
        body: request[body_start..request_end].to_vec(),
    })
}

fn write_response(stream: &mut TcpStream) -> io::Result<()> {
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    stream.flush()?;
    stream.shutdown(Shutdown::Both)
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then_some(value.trim())
    })
}

#[test]
fn exports_traces_metrics_and_logs_as_otlp_protobuf() {
    let server = MockHttpServer::start();
    let guard = NewRelicSubscriberInitializer::default()
        .newrelic_otlp_endpoint(server.endpoint())
        .newrelic_license_key("integration-test-license")
        .newrelic_service_name("integration-test")
        .host_name("integration-host")
        .with_ansi(false)
        .init()
        .expect("initialize telemetry against mock HTTP server");

    let meter = opentelemetry::global::meter("integration-test");
    let counter = meter.u64_counter("integration.test.counter").build();
    counter.add(1, &[]);

    let span = tracing::info_span!("integration_test_span");
    {
        let _entered = span.enter();
        tracing::info!("integration test log");
    }
    drop(span);
    drop(guard);

    server.wait_for_paths(&["/v1/traces", "/v1/metrics", "/v1/logs"]);
    let requests = server.requests();
    for path in ["/v1/traces", "/v1/metrics", "/v1/logs"] {
        let request = requests
            .iter()
            .find(|request| request.path == path)
            .expect("expected OTLP request");
        assert_eq!(
            header_value(&request.headers, "api-key"),
            Some("integration-test-license")
        );
        assert!(
            header_value(&request.headers, "content-type")
                .is_some_and(|value| value.starts_with("application/x-protobuf")),
            "expected protobuf content type for {path}"
        );
        assert!(
            !request.body.is_empty(),
            "expected protobuf body for {path}"
        );
    }
}
