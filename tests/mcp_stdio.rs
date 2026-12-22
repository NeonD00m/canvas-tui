use std::fs::{File, read_to_string, write};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "../examples/demo_server.rs"]
#[allow(dead_code)]
mod canvas_demo;

const FIXTURE_TOKEN: &str = "synthetic-stdio-token";
const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn discovery_probe_falls_back_to_initialize_on_the_same_subprocess() {
    let fixture = CanvasFixture::start();
    let directory = tempfile::tempdir().unwrap();
    let mut server = McpProcess::start(directory.path(), fixture.address);

    let probe = server.request("server/discover", json!({}));
    assert_eq!(probe["error"]["code"], -32601, "{probe}");
    assert!(probe.get("result").is_none(), "{probe}");

    server.initialize();
    let listed = server.request("tools/list", json!({}));
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| { tool["name"] == "list_courses" })
    );
    let courses = server.call("list_courses", json!({}));
    assert_eq!(courses["items"][0]["course_id"], "101");
    server.finish();
}

#[test]
fn serves_coursework_grades_and_feedback_over_stdio() {
    let fixture = CanvasFixture::start();
    let directory = tempfile::tempdir().unwrap();
    let mut server = McpProcess::start(directory.path(), fixture.address);

    server.initialize();

    let listed = server.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let mut names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "get_assignment",
            "get_assignment_feedback",
            "get_course_grades",
            "list_assignments",
            "list_courses",
            "list_upcoming_assignments"
        ]
    );
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
    }

    let courses = server.call("list_courses", json!({}));
    assert_eq!(courses["items"][0]["course_id"], "101");

    let first = server.call("list_assignments", json!({"course_id": "101"}));
    assert_eq!(first["items"][0]["assignment_id"], "901");
    assert!(first["items"][0].get("grade").is_none());
    let cursor = first["next_cursor"].as_str().unwrap();
    assert!(!cursor.contains("page=") && !cursor.contains("/api/"));
    let second = server.call(
        "list_assignments",
        json!({"course_id": "101", "cursor": cursor}),
    );
    assert_eq!(second["items"][0]["assignment_id"], "906");
    assert_eq!(second["next_cursor"], Value::Null);
    server.tool_error(
        "list_assignments",
        json!({"course_id": "204", "cursor": cursor}),
    );
    server.tool_error(
        "get_assignment_feedback",
        json!({"course_id": 101, "assignment_id": "901"}),
    );

    let upcoming = server.call(
        "list_upcoming_assignments",
        json!({"start": "2026-12-22T00:00:00Z", "end": "2026-12-24T00:00:00Z"}),
    );
    let upcoming = upcoming["items"].as_array().unwrap();
    assert_eq!(upcoming.len(), 1);
    assert_eq!(upcoming[0]["assignment_id"], "901");
    server.tool_error(
        "list_upcoming_assignments",
        json!({"start": "2026-12-24T00:00:00Z", "end": "2026-12-22T00:00:00Z"}),
    );

    let assignment = server.call(
        "get_assignment",
        json!({"course_id": "101", "assignment_id": "901"}),
    );
    let description = assignment["description"].as_str().unwrap();
    assert!(description.contains("Implement a round-robin scheduler"));
    assert!(!description.contains("<h2>"));
    assert_eq!(
        assignment["assignment_url"],
        format!("http://{}/courses/101/assignments/901", fixture.address)
    );

    let grades = server.call("get_course_grades", json!({"course_id": "101"}));
    assert_eq!(grades["current_percent"], 91.5);
    assert_eq!(grades["final_percent"], 86.0);
    let rows = grades["items"].as_array().unwrap();
    let zero = rows
        .iter()
        .find(|row| row["assignment_id"] == "903")
        .unwrap();
    assert_eq!(zero["grade"]["score"], 0.0);
    assert_eq!(zero["grade"]["grade_matches_current_submission"], false);
    let unposted = rows
        .iter()
        .find(|row| row["assignment_id"] == "904")
        .unwrap();
    assert_eq!(unposted["grade"]["score"], Value::Null);
    assert_eq!(unposted["grade"]["grade"], Value::Null);
    let hidden = server.call("get_course_grades", json!({"course_id": "204"}));
    assert_eq!(hidden["totals_hidden"], true);
    assert_eq!(hidden["current_percent"], Value::Null);
    assert_eq!(hidden["final_percent"], Value::Null);
    assert_eq!(hidden["items"][0]["grade"]["score"], 80.0);
    server.tool_error("get_course_grades", json!({"course_id": "777"}));

    let feedback = server.call(
        "get_assignment_feedback",
        json!({"course_id": "101", "assignment_id": "901"}),
    );
    assert_eq!(feedback["grade"]["score"], Value::Null);
    assert_eq!(
        feedback["comments"][0]["text"],
        "Please include the test log when you revise."
    );
    let rubric = server.call(
        "get_assignment_feedback",
        json!({"course_id": "101", "assignment_id": "903"}),
    );
    assert_eq!(rubric["grade"]["score"], 95.0);
    assert_eq!(rubric["rubric"][0]["criterion"], "Safety checks");
    assert_eq!(rubric["rubric"][0]["comment"], "Add a double-free test.");
    assert_eq!(rubric["rubric"][0]["points"], Value::Null);
    server.tool_error(
        "get_assignment_feedback",
        json!({"course_id": "101", "assignment_id": "905"}),
    );

    server.finish();
    let stderr = read_to_string(directory.path().join("stderr.log")).unwrap();
    for private_value in [
        FIXTURE_TOKEN,
        "Please include the test log",
        "Add a double-free test.",
    ] {
        assert!(!stderr.contains(private_value), "{stderr}");
    }
    assert!(!directory.path().join("session.json").exists());

    let requests = fixture.requests.lock().unwrap();
    assert!(requests.iter().all(|request| request.method == "GET"));
    assert!(requests.iter().all(|request| request.authenticated));
    assert!(requests.iter().all(|request| {
        !request.target.contains("read_status") && !request.target.contains("read_state")
    }));
    assert!(
        requests
            .iter()
            .all(|request| !request.target.contains("/courses/777/assignments"))
    );
    assert!(requests.iter().any(|request| {
        request
            .target
            .starts_with("/api/v1/courses/101/assignments/901/submissions/1?")
            && request.target.contains("submission_comments")
            && request.target.contains("rubric_assessment")
    }));
}

struct McpProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    responses: Receiver<io::Result<String>>,
    next_id: u64,
}

impl McpProcess {
    fn start(directory: &Path, address: SocketAddr) -> Self {
        let config = directory.join("config.toml");
        write(
            &config,
            "base_url = \"http://127.0.0.1:9\"\ntoken = \"unused-config-token\"\npersist_session = false\n",
        )
        .unwrap();
        let stderr = File::create(directory.join("stderr.log")).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_canvas-tui"))
            .args(["mcp", "--config"])
            .arg(config)
            .current_dir(directory)
            .env("CANVAS_BASE_URL", format!("http://{address}"))
            .env("CANVAS_TOKEN", FIXTURE_TOKEN)
            .env("CANVAS_CONFIG", directory.join("ignored.toml"))
            .env_remove("CANVAS_COOKIE")
            .env("NO_PROXY", "127.0.0.1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();

        let stdout = child.stdout.take().unwrap();
        let (send, responses) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            responses,
            next_id: 1,
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn initialize(&mut self) {
        let initialize = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "canvas-stdio-test", "version": "1.0.0"}
            }),
        );
        assert_eq!(initialize["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(initialize["result"]["serverInfo"]["name"], "canvas-tui");
        assert!(initialize["result"]["capabilities"]["tools"].is_object());
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let line = self
            .responses
            .recv_timeout(TIMEOUT)
            .unwrap_or_else(|err| panic!("{method} received no reply: {err}"))
            .unwrap();
        let reply: Value =
            serde_json::from_str(&line).unwrap_or_else(|err| panic!("invalid MCP stdout: {err}"));
        assert_eq!(reply["jsonrpc"], "2.0", "{reply}");
        assert_eq!(reply["id"], id, "{method}: {reply}");
        reply
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(reply.get("error").is_none(), "{name}: {reply}");
        let result = &reply["result"];
        assert_ne!(result["isError"], true, "{name}: {reply}");
        let structured = &result["structuredContent"];
        assert!(structured.is_object(), "{name}: {reply}");
        let fallback: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&fallback, structured);
        structured.clone()
    }

    fn tool_error(&mut self, name: &str, arguments: Value) {
        let reply = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{name} should fail: {reply}"
        );
    }

    fn finish(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "unexpected MCP exit: {status}");
                break;
            }
            assert!(Instant::now() < deadline, "MCP did not exit after EOF");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Request {
    method: String,
    target: String,
    authenticated: bool,
}

struct CanvasFixture {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<Request>>>,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CanvasFixture {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stopping = Arc::new(AtomicBool::new(false));
        let log = Arc::clone(&requests);
        let stop = Arc::clone(&stopping);
        let thread = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let request = serve(stream).unwrap();
                        log.lock().unwrap().push(request);
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(err) => panic!("fixture accept failed: {err}"),
                }
            }
        });
        Self {
            address,
            requests,
            stopping,
            thread: Some(thread),
        }
    }
}

impl Drop for CanvasFixture {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

fn serve(mut stream: TcpStream) -> io::Result<Request> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut lines = BufReader::new(&stream).lines();
    let first = lines.next().transpose()?.unwrap_or_default();
    let mut words = first.split_whitespace();
    let method = words.next().unwrap_or_default().to_owned();
    let target = words.next().unwrap_or_default().to_owned();
    let mut authenticated = false;
    for header in lines {
        let header = header?;
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Authorization")
        {
            authenticated = value.trim() == format!("Bearer {FIXTURE_TOKEN}");
        }
    }
    let (status, content_type, body, link) = fixture_response(&target);
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {content_type}\r\n{link}Content-Length: {length}\r\n\r\n"
    )?;
    stream.write_all(&body)?;
    Ok(Request {
        method,
        target,
        authenticated,
    })
}

fn fixture_response(target: &str) -> (&'static str, &'static str, Vec<u8>, &'static str) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path == "/api/v1/courses/777" {
        return json_response(json!({
            "id": 777,
            "enrollments": [{
                "type": "StudentEnrollment",
                "user_id": 2,
                "computed_current_score": 98.0
            }]
        }));
    }
    if path == "/api/v1/courses/204" {
        let (_, _, body) = canvas_demo::route(path);
        let mut course: Value = serde_json::from_slice(&body).unwrap();
        course["hide_final_grades"] = json!(true);
        return json_response(course);
    }
    if path == "/api/v1/courses/204/assignments" {
        return json_response(json!([{
            "id": 902,
            "name": "Problem Set 6: Eigenvalues",
            "points_possible": 100,
            "published": true,
            "submission": {
                "user_id": 1,
                "score": 80,
                "grade": "80",
                "posted_at": "2026-12-24T00:00:00Z"
            }
        }]));
    }
    if path == "/api/v1/courses/101/assignments/905" {
        return json_response(json!({"id": 905, "name": "Midterm Exam"}));
    }
    if path == "/api/v1/courses/101/assignments/905/submissions/1" {
        return (
            "403 Forbidden",
            "application/json",
            b"{\"message\":\"feedback unavailable\"}".to_vec(),
            "",
        );
    }
    let (status, content_type, body) = canvas_demo::route(path);
    if path == "/api/v1/courses/101/assignments" {
        if query.split('&').any(|pair| pair == "page=2") {
            return json_response(json!([{
                "id": 906,
                "assignment_group_id": 10,
                "name": "Lab 4: Synchronization",
                "published": true
            }]));
        }
        let mut page: Value = serde_json::from_slice(&body).unwrap();
        page[1]["submission"]["score"] = json!(0);
        page[1]["submission"]["grade"] = json!("0");
        page[1]["submission"]["grade_matches_current_submission"] = json!(false);
        page[2]["submission"]["posted_at"] = Value::Null;
        return (
            status,
            content_type,
            page.to_string().into_bytes(),
            "Link: </api/v1/courses/101/assignments?page=2>; rel=\"next\"\r\n",
        );
    }
    (status, content_type, body, "")
}

fn json_response(body: Value) -> (&'static str, &'static str, Vec<u8>, &'static str) {
    (
        "200 OK",
        "application/json",
        body.to_string().into_bytes(),
        "",
    )
}
