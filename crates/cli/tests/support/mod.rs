pub mod preview;

use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub struct Home(PathBuf);

impl Home {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = env::temp_dir().join(format!("sakana-mcp-{}-{id}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let home = Self(base);
        for dir in ["work", ".sakana", "config", "cache"] {
            fs::create_dir(home.0.join(dir)).unwrap();
        }
        home
    }

    pub fn root(&self) -> PathBuf {
        let dir = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            "config"
        };
        self.0.join(dir).join("ai.sakana.sakanacode")
    }

    pub fn run(&self, cmd: &mut Command, input: &str, base_url: &str) -> String {
        let stdout = self.0.join("stdout");
        let stderr = self.0.join("stderr");
        let child = cmd
            .current_dir(self.0.join("work"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.0)
            .env("SAKANA_HOME", self.0.join(".sakana"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .env("SAKANA_STD_TOOLS_DIR", self.first_modules())
            .env("SAKANA_BASE_URL", base_url)
            .env("SAKANA_API_KEY", "invented")
            .env("SAKANA_DISABLE_AUTOUPDATE", "1")
            .env("SAKANA_MAX_RETRIES", "0")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .stdin(Stdio::piped())
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let mut child = Running(child);
        child
            .0
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let start = Instant::now();
        let success = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status.success();
            }
            if start.elapsed() > Duration::from_secs(45) {
                break false;
            }
            thread::sleep(Duration::from_millis(10));
        };
        let text = fs::read_to_string(stdout).unwrap();
        assert!(
            success,
            "{cmd:?}\n{text}\n{}\n{}",
            fs::read_to_string(stderr).unwrap(),
            fs::read_to_string(self.0.join(".sakana/cli-log.txt")).unwrap_or_default()
        );
        text
    }

    /// Sakana Code reads the modules in this folder before the ones in wasm_tools.
    pub fn first_modules(&self) -> PathBuf {
        self.0.join("first")
    }

    /// sakana-mcp in this home, for a test that starts it itself.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sakana-mcp"));
        cmd.args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"));
        cmd
    }

    pub fn add(&self, name: &str, url: &str, choice: &str) -> String {
        self.run(
            Command::new(env!("CARGO_BIN_EXE_sakana-mcp")).args(["add", name, url]),
            &format!("{choice}\ny\n"),
            url,
        )
    }

    pub fn model(&self, call: Option<(&str, Value)>) -> Vec<Exchange> {
        self.model_with(call, || ())
    }

    /// Run `before_call` while Sakana Code waits for the model to choose the tool.
    pub fn model_with(
        &self,
        call: Option<(&str, Value)>,
        mut before_call: impl FnMut() + Send + 'static,
    ) -> Vec<Exchange> {
        let mut call = call.map(|(name, args)| (name.to_owned(), args.to_string()));
        let mock = Server::start(move |mut stream, _| {
            let request = Request::read(&stream);
            if request.first_line.starts_with("GET ") {
                respond(&mut stream, "application/json", r#"{"data":[]}"#);
                return None;
            }
            let tools = request.json["tools"].as_array();
            let offer = call.as_ref().is_some_and(|(name, _)| {
                tools.is_some_and(|list| list.iter().any(|t| t["name"] == *name))
            });
            let event = if offer {
                before_call();
                let (name, arguments) = call.take().unwrap();
                json!({"type":"response.output_item.done","output_index":0,"item":{
                    "type":"function_call","name":name,"call_id":"chosen","arguments":arguments}})
            } else {
                json!({"type":"response.output_text.delta","delta":"done"})
            };
            let data = format!("data: {event}\n\ndata: {{\"type\":\"response.completed\"}}\n\n");
            let sent = Instant::now();
            respond(&mut stream, "text/event-stream", &data);
            Some(Exchange { request, sent })
        });
        let sakana = fs::canonicalize(env::var_os("SAKANA_BIN").expect("set SAKANA_BIN")).unwrap();
        let mut cmd = Command::new(sakana);
        cmd.args([
            "--permission-mode",
            "read-only",
            "--no-web-search",
            "exec",
            "use the selected tool",
        ]);
        self.run(&mut cmd, "", &mock.url);
        mock.finish()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub struct Exchange {
    pub request: Request,
    pub sent: Instant,
}

pub struct Request {
    pub received: Instant,
    pub first_line: String,
    pub headers: Vec<(String, String)>,
    pub json: Value,
    pub bytes: usize,
}

impl Request {
    pub fn read(stream: &TcpStream) -> Self {
        let received = Instant::now();
        let mut input = BufReader::new(stream);
        let mut lines = input.by_ref().lines().map(Result::unwrap);
        let first_line = lines.next().unwrap();
        let mut headers = Vec::new();
        let mut bytes = 0;
        for line in lines.take_while(|line| !line.is_empty()) {
            let (key, value) = line.split_once(':').unwrap();
            if key.eq_ignore_ascii_case("content-length") {
                bytes = value.trim().parse().unwrap()
            }
            headers.push((key.to_ascii_lowercase(), value.trim().to_string()));
        }
        let mut body = vec![0; bytes];
        input.read_exact(&mut body).unwrap();
        let json = if bytes == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        Self {
            received,
            first_line,
            headers,
            json,
            bytes,
        }
    }

    /// JSON-RPC method, `response` for an answer to the server, or the HTTP method.
    pub fn name(&self) -> &str {
        if self.json.is_null() {
            return self.first_line.split(' ').next().unwrap();
        }
        self.json["method"].as_str().unwrap_or("response")
    }

    pub fn header(&self, key: &str) -> &str {
        let values: Vec<_> = self.headers.iter().filter(|(k, _)| k == key).collect();
        assert_eq!(values.len(), 1, "{key}: {:?}", self.headers);
        &values[0].1
    }
}

pub fn respond(stream: &mut TcpStream, kind: &str, body: &str) {
    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
}

pub struct Server<T> {
    pub url: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<T>>>,
}

impl<T: Send + 'static> Server<T> {
    pub fn start(
        mut handle: impl FnMut(TcpStream, &AtomicBool) -> Option<T> + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            let mut records = Vec::new();
            loop {
                match listener.accept() {
                    Ok((socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        socket
                            .set_write_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        if let Some(item) = handle(socket, &stopped) {
                            records.push(item)
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            records
        });
        Self {
            url,
            stop,
            worker: Some(worker),
        }
    }

    pub fn finish(mut self) -> Vec<T> {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap()
    }
}

impl<T> Drop for Server<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}
