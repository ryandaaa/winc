use std::time::{Duration, Instant};

use winc_config::Json;

use super::*;

fn update(json: &str) -> Json {
    Json::parse(json).unwrap()
}

#[test]
fn chunks_join_and_tool_calls_update_in_place() {
    let mut thread = Thread::default();
    thread.apply(&update(
        r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hel"}}"#,
    ));
    thread.apply(&update(
        r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"lo"}}"#,
    ));
    let applied = thread.apply(&update(
        r#"{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Edit a.rs","kind":"edit","status":"pending","locations":[{"path":"/p/a.rs","line":3}]}"#,
    ));
    assert_eq!(applied.locations[0].line, Some(3));
    thread.apply(&update(
        r#"{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"diff","path":"/p/a.rs","oldText":"a\nb\n","newText":"a\nc\nd\n"}]}"#,
    ));
    thread.apply(&update(
        r#"{"sessionUpdate":"plan","entries":[{"content":"Read","priority":"high","status":"completed"},{"content":"Edit","priority":"high","status":"in_progress"}]}"#,
    ));
    assert_eq!(thread.entries.len(), 3);
    assert_eq!(thread.entries[0], Entry::Agent("Hello".into()));
    let Entry::Tool(call) = &thread.entries[1] else {
        panic!()
    };
    assert_eq!(call.status, Status::Completed);
    assert_eq!(call.kind, ToolKind::Edit);
    assert_eq!(call.diffs[0].counts(), (2, 1));
    let Entry::Plan(plan) = &thread.entries[2] else {
        panic!()
    };
    assert_eq!(plan[1].status, Status::InProgress);
}

#[test]
fn file_uris_escape_spaces() {
    assert_eq!(
        file_uri(std::path::Path::new("/home/a b/x.rs")),
        "file:///home/a%20b/x.rs"
    );
}

/// A fake agent written in shell: it answers the handshake, then for the prompt sends a
/// message chunk, asks for permission, reads a file through the client and ends the turn.
#[cfg(unix)]
const FAKE_AGENT: &str = r#"
read -r line
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"fake","title":"Fake Agent"},"agentCapabilities":{},"authMethods":[]}}'
read -r line
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s1","modes":{"currentModeId":"ask","availableModes":[{"id":"ask","name":"Ask"},{"id":"code","name":"Code"}]}}}'
read -r line
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Working"}}}}'
echo '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"t1","title":"Run tests"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}'
read -r answer
echo '{"jsonrpc":"2.0","id":7,"method":"fs/read_text_file","params":{"sessionId":"s1","path":"/tmp/x.txt"}}'
read -r content
case "$answer$content" in
  *'"optionId":"yes"'*'"content":"hello"'*) text=ok ;;
  *) text=bad ;;
esac
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":" '$text'"}}}}'
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
read -r line
"#;

#[cfg(unix)]
fn wait_for(agent: &mut Agent, mut done: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_secs(10) {
        for event in agent.poll() {
            let stop = done(&event);
            seen.push(event);
            if stop {
                return seen;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out; saw {seen:?}");
}

#[cfg(unix)]
#[test]
fn talks_to_an_agent_over_stdio() {
    let launch = Launch {
        command: "sh".into(),
        args: vec!["-c".into(), FAKE_AGENT.into()],
        env: Vec::new(),
        cwd: std::env::temp_dir(),
    };
    let mut agent = Agent::start(&launch, || {}).unwrap();
    wait_for(&mut agent, |e| *e == Event::Ready);
    assert_eq!(agent.name.as_deref(), Some("Fake Agent"));
    assert_eq!(agent.modes().len(), 2);
    agent.prompt("run the tests", &[]);
    assert!(agent.busy());

    let events = wait_for(&mut agent, |e| matches!(e, Event::Permission(_)));
    let Some(Event::Permission(request)) = events.last().cloned() else {
        panic!()
    };
    assert_eq!(request.title, "Run tests");
    assert!(request.options[0].allows());
    agent.answer_permission(request.id, Some("yes"));

    let events = wait_for(&mut agent, |e| matches!(e, Event::ReadFile { .. }));
    let Some(Event::ReadFile { id, path, .. }) = events.last().cloned() else {
        panic!()
    };
    assert_eq!(path, std::path::PathBuf::from("/tmp/x.txt"));
    agent.reply_text(id, Ok("hello".into()));

    wait_for(&mut agent, |e| matches!(e, Event::TurnEnded(_)));
    assert!(!agent.busy());
    assert_eq!(agent.thread.entries[0], Entry::User("run the tests".into()));
    assert_eq!(agent.thread.entries[1], Entry::Agent("Working".into()));
    // The permission request brought in the tool call it is about.
    assert!(matches!(&agent.thread.entries[2], Entry::Tool(t) if t.title == "Run tests"));
    assert_eq!(agent.thread.entries[3], Entry::Agent(" ok".into()));
}

#[cfg(unix)]
#[test]
fn terminal_collects_output_and_exit() {
    use crate::terminal::{Terminals, Wake};
    let wake: Wake = std::sync::Arc::new(|| {});
    let mut terminals = Terminals::default();
    let args = ["-c".to_owned(), "echo one; echo two >&2; exit 3".to_owned()];
    let id = terminals
        .create("sh", &args, &[], std::path::Path::new("/"), None, &wake)
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (text, exit) = loop {
        let (text, _, exit) = terminals.output(&id).unwrap();
        if let Some(exit) = exit {
            break (text, exit);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the command did not end"
        );
        std::thread::yield_now();
    };
    assert!(text.contains("one") && text.contains("two"), "{text}");
    assert_eq!(exit.code, Some(3));
    assert_eq!(
        terminals.command(&id),
        Some("sh -c echo one; echo two >&2; exit 3")
    );
}

#[test]
fn base64_pads() {
    use crate::client::base64;
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
}

#[test]
fn diff_lines_keep_context_around_changes() {
    let diff = crate::Diff {
        path: "a".into(),
        old: Some("1\n2\n3\n4\n5\n6\n7\n8\n9\n".into()),
        new: "1\n2\nthree\n4\n5\n6\n7\n8\nnine\n".into(),
    };
    let lines: Vec<String> = diff
        .lines(1)
        .into_iter()
        .map(|(k, l)| format!("{k}{l}"))
        .collect();
    assert_eq!(
        lines,
        [" 2", "-3", "+three", " 4", "~", " 8", "-9", "+nine"]
    );
}
