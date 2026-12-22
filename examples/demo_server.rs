//! Pure-stdlib fictional Canvas LMS mock server for trying `canvas-tui` and
//! recording demos without any real account or student data.
//!
//! Run in terminal 1:
//!   cargo run --example demo_server
//!
//! Run in terminal 2 (PowerShell):
//!   $env:CANVAS_BASE_URL = "http://127.0.0.1:7878"
//!   $env:CANVAS_TOKEN = "demo-token"
//!   cargo run
//!
//! Or Bash / zsh:
//!   CANVAS_BASE_URL=http://127.0.0.1:7878 CANVAS_TOKEN=demo-token cargo run

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

const BIND_ADDR: &str = "127.0.0.1:7878";

fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind(BIND_ADDR)?;
    println!("Demo Canvas server listening on http://{BIND_ADDR}");
    println!("Connect with:");
    println!("  CANVAS_BASE_URL=http://{BIND_ADDR} CANVAS_TOKEN=demo-token cargo run");

    for stream in listener.incoming() {
        match stream {
            Ok(sock) => {
                thread::spawn(move || {
                    let _ = handle_client(sock);
                });
            }
            Err(err) => eprintln!("accept error: {err}"),
        }
    }
    Ok(())
}

fn handle_client(mut stream: TcpStream) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 16 * 1024 {
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf);
    let first_line = head.lines().next().unwrap_or("");
    let target = first_line.split_whitespace().nth(1).unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");

    let (status, content_type, body) = route(path);
    let resp = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {content_type}\r\nX-Rate-Limit-Remaining: 699.5\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

pub(crate) fn route(path: &str) -> (&'static str, &'static str, Vec<u8>) {
    let json = |s: &str| {
        (
            "200 OK",
            "application/json; charset=utf-8",
            s.as_bytes().to_vec(),
        )
    };

    match path {
        "/api/v1/users/self/profile" => json(r#"{"id":1,"name":"John Doe","short_name":"John"}"#),
        "/api/v1/planner/items" => json(
            r#"[
              {"course_id":101,"context_name":"CS 101: Intro to Systems","plannable_type":"assignment","plannable_id":901,"plannable_date":"2026-12-23T07:59:00Z","plannable":{"id":901,"title":"Lab 3: Process Scheduler","points_possible":100},"submissions":{"submitted":false,"graded":false,"missing":false}},
              {"course_id":204,"context_name":"MATH 204: Linear Algebra","plannable_type":"assignment","plannable_id":902,"plannable_date":"2026-12-26T23:59:00Z","plannable":{"id":902,"title":"Problem Set 6: Eigenvalues","points_possible":50},"submissions":{"submitted":true,"graded":true,"missing":false}},
              {"course_id":101,"context_name":"CS 101: Intro to Systems","plannable_type":"announcement","plannable_id":701,"plannable_date":"2026-12-21T18:00:00Z","plannable":{"id":701,"title":"Office Hours Moved to Room 214"}}
            ]"#,
        ),
        "/api/v1/users/self/todo" => json(
            r#"[
              {"type":"submitting","context_type":"Course","course_id":101,"context_name":"CS 101: Intro to Systems","assignment":{"id":901,"name":"Lab 3: Process Scheduler","due_at":"2026-12-23T07:59:00Z","points_possible":100}}
            ]"#,
        ),
        "/api/v1/courses" => json(
            r#"[
              {"id":101,"name":"CS 101: Intro to Systems","course_code":"CS 101","workflow_state":"available","is_favorite":true,"term":{"name":"Winter Term"},"start_at":"2026-09-01T07:00:00Z","end_at":"2027-06-01T07:00:00Z"},
              {"id":204,"name":"MATH 204: Linear Algebra","course_code":"MATH 204","workflow_state":"available","is_favorite":true,"term":{"name":"Winter Term"},"start_at":"2026-09-01T07:00:00Z","end_at":"2027-06-01T07:00:00Z"},
              {"id":310,"name":"PHYS 150: Waves & Optics","course_code":"PHYS 150","workflow_state":"available","is_favorite":false,"term":{"name":"Spring Term"},"start_at":"2099-01-04T08:00:00Z","end_at":"2099-03-26T07:00:00Z"},
              {"id":311,"name":"ECE 120: Signals & Systems","course_code":"ECE 120","workflow_state":"unpublished","is_favorite":false,"term":{"name":"Spring Term"},"start_at":"2099-01-04T08:00:00Z","end_at":"2099-03-26T07:00:00Z"},
              {"id":90,"name":"CS 090: Foundations","course_code":"CS 090","workflow_state":"available","is_favorite":false,"term":{"name":"Fall Term"},"start_at":"2024-09-01T07:00:00Z","end_at":"2024-12-20T08:00:00Z"}
            ]"#,
        ),
        "/api/v1/courses/101" => json(
            r#"{"id":101,"name":"CS 101: Intro to Systems","course_code":"CS 101","default_view":"modules","apply_assignment_group_weights":true,"hide_final_grades":false,"has_grading_periods":false,"has_weighted_grading_periods":false,"restrict_quantitative_data":false,"enrollments":[{"type":"student","user_id":1,"computed_current_score":91.5,"computed_final_score":86.0}]}"#,
        ),
        "/api/v1/courses/204" => json(
            r#"{"id":204,"name":"MATH 204: Linear Algebra","course_code":"MATH 204","default_view":"wiki","apply_assignment_group_weights":false,"hide_final_grades":false,"has_grading_periods":false,"has_weighted_grading_periods":false,"restrict_quantitative_data":false,"enrollments":[{"type":"student","user_id":1,"computed_current_score":94.0,"computed_final_score":94.0}]}"#,
        ),
        "/api/v1/courses/310" => json(
            r#"{"id":310,"name":"PHYS 150: Waves & Optics","course_code":"PHYS 150","default_view":"modules","start_at":"2099-01-04T08:00:00Z","end_at":"2099-03-26T07:00:00Z","apply_assignment_group_weights":false,"hide_final_grades":false,"has_grading_periods":false,"has_weighted_grading_periods":false,"restrict_quantitative_data":false}"#,
        ),
        "/api/v1/courses/101/modules" | "/api/v1/courses/310/modules" => json(
            r#"[
              {"id":501,"position":1,"name":"Week 1: Getting Started","state":"completed","items_count":3},
              {"id":502,"position":2,"name":"Week 2: Processes & Threads","state":"unlocked","items_count":3}
            ]"#,
        ),
        "/api/v1/courses/101/modules/501/items" | "/api/v1/courses/310/modules/501/items" => json(
            r#"[
              {"id":601,"position":1,"title":"Course Overview","type":"Page","indent":0,"page_url":"overview","completion_requirement":{"completed":true}},
              {"id":602,"position":2,"title":"Syllabus.pdf","type":"File","indent":1,"content_id":801,"completion_requirement":{"completed":true}},
              {"id":603,"position":3,"title":"Lab 3: Process Scheduler","type":"Assignment","indent":1,"content_id":901,"completion_requirement":{"completed":false}}
            ]"#,
        ),
        "/api/v1/courses/101/pages/overview"
        | "/api/v1/courses/204/front_page"
        | "/api/v1/courses/310/pages/overview" => json(
            r#"{"page_id":401,"url":"overview","title":"Course Overview","body":"<h1>Welcome!</h1><p>Read the <a href=\"http://127.0.0.1:7878/courses/101/files/801\">Syllabus PDF</a> before Friday.</p><p>Start on <a href=\"http://127.0.0.1:7878/courses/101/assignments/901\">Lab 3: Process Scheduler</a> or check the <a href=\"https://example.org/schedule\">external schedule</a>.</p>"}"#,
        ),
        "/api/v1/courses/101/discussion_topics/701" => json(
            r#"{"id":701,"title":"Office Hours Moved to Room 214","message":"<p>Thursday office hours will meet in <strong>Engineering 214</strong> from 2:00 PM to 4:00 PM.</p>"}"#,
        ),
        "/api/v1/courses/101/users" => json(
            r#"[
              {"id":1,"name":"John Doe","enrollments":[{"type":"StudentEnrollment","role":"Student"}]},
              {"id":2,"name":"Sherlock Holmes","enrollments":[{"type":"TeacherEnrollment","role":"Instructor"}]},
              {"id":3,"name":"Dr. John Watson","enrollments":[{"type":"TaEnrollment","role":"TA"}]}
            ]"#,
        ),
        "/api/v1/courses/101/assignment_groups" => json(
            r#"[
              {"id":10,"position":1,"name":"Labs","group_weight":60,"rules":{"drop_lowest":1,"drop_highest":0,"never_drop":[]}},
              {"id":11,"position":2,"name":"Exams","group_weight":40,"rules":{}}
            ]"#,
        ),
        "/api/v1/courses/101/assignments" => json(
            r#"[
              {"id":901,"assignment_group_id":10,"position":1,"name":"Lab 3: Process Scheduler","due_at":"2026-12-23T07:59:00Z","lock_at":"2026-12-25T07:59:00Z","points_possible":100,"published":true,"grading_type":"points","omit_from_final_grade":false,"submission_types":["online_upload"],"submission":{"user_id":1,"attempt":null,"workflow_state":"unsubmitted","score":null,"excused":null,"late":false,"missing":false}},
              {"id":903,"assignment_group_id":10,"position":2,"name":"Lab 1: Memory Allocator","due_at":"2026-11-10T07:59:00Z","points_possible":100,"published":true,"grading_type":"points","omit_from_final_grade":false,"submission_types":["online_upload"],"submission":{"user_id":1,"attempt":1,"workflow_state":"graded","score":95,"grade":"95","posted_at":"2026-11-13T17:00:00Z","excused":false,"late":false,"missing":false}},
              {"id":904,"assignment_group_id":10,"position":3,"name":"Lab 2: Thread Pool","due_at":"2026-11-24T07:59:00Z","points_possible":100,"published":true,"grading_type":"points","omit_from_final_grade":false,"submission_types":["online_upload"],"submission":{"user_id":1,"attempt":1,"workflow_state":"graded","score":72,"grade":"72","posted_at":"2026-11-27T17:00:00Z","excused":false,"late":false,"missing":false}},
              {"id":905,"assignment_group_id":11,"position":1,"name":"Midterm Exam","due_at":"2026-11-17T20:00:00Z","points_possible":100,"published":true,"grading_type":"points","omit_from_final_grade":false,"submission_types":["on_paper"],"submission":{"user_id":1,"attempt":1,"workflow_state":"graded","score":88,"grade":"88","posted_at":"2026-11-20T17:00:00Z","excused":false,"late":false,"missing":false}}
            ]"#,
        ),
        "/api/v1/courses/101/assignments/901" => json(
            r#"{
              "id":901,"assignment_group_id":10,"name":"Lab 3: Process Scheduler",
              "description":"<h2>Overview</h2><p>Implement a round-robin scheduler using the <a href=\"http://127.0.0.1:7878/courses/101/files/801\">Syllabus PDF</a> starter guide.</p><ul><li>Handle context switching</li><li>Avoid starvation</li><li>Submit unit test logs</li></ul>",
              "due_at":"2026-12-23T07:59:00Z","lock_at":"2026-12-25T07:59:00Z","points_possible":100,
              "locked_for_user":false,
              "rubric_settings":{"id":5,"title":"Lab Rubric","points_possible":100,"hide_points":false,"hide_score_total":false},
              "rubric":[
                {"id":"c1","description":"Correctness","points":70,"criterion_use_range":false,"ratings":[{"id":"r1","description":"Full Credit","points":70},{"id":"r2","description":"Partial","points":40}]},
                {"id":"c2","description":"Tests & Style","points":30,"criterion_use_range":false,"ratings":[{"id":"r3","description":"Clean","points":30},{"id":"r4","description":"Needs Work","points":15}]}
              ]
            }"#,
        ),
        "/api/v1/courses/101/assignments/901/submissions/1" => json(
            r#"{"user_id":1,"attempt":1,"workflow_state":"submitted","submitted_at":"2026-12-20T04:00:00Z","graded_at":null,"score":null,"grade":null,"posted_at":null,"late":false,"missing":false,"excused":false,"grade_matches_current_submission":true,"submission_history":[],"submission_comments":[{"comment":"Please include the test log when you revise.","created_at":"2026-12-20T18:00:00Z","attempt":1}],"rubric_assessment":{"c1":{"rating_id":"r1","points":70,"comments":"Solid queue design."}}}"#,
        ),
        "/api/v1/courses/101/assignments/903" => json(
            r#"{
              "id":903,"assignment_group_id":10,"name":"Lab 1: Memory Allocator",
              "description":"<p>Implement an allocator for fixed-size blocks.</p>",
              "due_at":"2026-11-10T07:59:00Z","points_possible":100,"locked_for_user":false,
              "rubric_settings":{"id":6,"title":"Allocator Rubric","hide_points":true,"hide_score_total":true},
              "rubric":[{"id":"c3","description":"Safety checks","points":75,"ratings":[{"id":"r5","description":"Thorough","points":75}]}]
            }"#,
        ),
        "/api/v1/courses/101/assignments/903/submissions/1" => json(
            r#"{
              "user_id":1,"attempt":1,"workflow_state":"graded","submitted_at":"2026-11-10T04:00:00Z",
              "score":95,"grade":"95","posted_at":"2026-11-13T17:00:00Z","grade_matches_current_submission":true,
              "submission_comments":[{"comment":"Good explanation of block reuse.","created_at":"2026-11-13T17:00:00Z","attempt":1}],
              "rubric_assessment":{"c3":{"rating_id":"r5","points":75,"comments":"Add a double-free test."}}
            }"#,
        ),
        "/api/v1/courses/101/folders/root" => json(
            r#"{"id":300,"name":"course files","parent_folder_id":null,"folders_count":1,"files_count":1,"locked_for_user":false}"#,
        ),
        "/api/v1/folders/300/folders" => json(
            r#"[{"id":301,"name":"Lecture Slides","parent_folder_id":300,"folders_count":0,"files_count":1,"locked_for_user":false}]"#,
        ),
        "/api/v1/folders/300/files" => json(
            r#"[{"id":801,"display_name":"Syllabus.pdf","filename":"Syllabus.pdf","content-type":"application/pdf","size":46,"modified_at":"2026-09-01T07:00:00Z","locked_for_user":false}]"#,
        ),
        "/api/v1/courses/101/files/801" => json(
            r#"{"id":801,"display_name":"Syllabus.pdf","filename":"Syllabus.pdf","content-type":"application/pdf","size":46,"modified_at":"2026-09-01T07:00:00Z","url":"http://127.0.0.1:7878/demo-files/801"}"#,
        ),
        "/demo-files/801" => (
            "200 OK",
            "text/plain; charset=utf-8",
            b"Demo syllabus placeholder (not a real PDF).\n".to_vec(),
        ),
        _ => (
            "404 Not Found",
            "application/json; charset=utf-8",
            b"{\"message\":\"demo route not found\"}".to_vec(),
        ),
    }
}
