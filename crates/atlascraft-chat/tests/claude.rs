//! The Claude adapter against a fake CLI. The fake is a shell script.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use atlascraft_chat::{
    ChatError, ChatSession, Decision, Event, McpServer, Options, Provider, TurnOutcome,
};

type Outcome = Result<(), Box<dyn std::error::Error>>;

fn start(name: &str) -> Result<(Box<dyn ChatSession>, PathBuf), ChatError> {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    // Logs of an earlier run; they may not be there.
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    let mcp = McpServer::atlascraft("atlascraft-cli".into(), &[], std::slice::from_ref(&folder))?;
    let session = Provider::Claude.start(Options {
        program: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-claude.sh"),
        folder: folder.clone(),
        model: Some("sonnet".to_owned()),
        mcp: Some(mcp),
        waker: None,
    })?;
    Ok((session, folder))
}

/// Events up to and including the first that `last` accepts.
fn until(session: &mut Box<dyn ChatSession>, last: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = session.next_event(Duration::from_secs(10)) {
        let done = last(&event);
        events.push(event);
        if done {
            break;
        }
    }
    events
}

fn turn_end(event: &Event) -> bool {
    matches!(event, Event::TurnEnd(_))
}

#[test]
fn a_turn_with_a_tool_waits_for_the_user() -> Outcome {
    let (mut session, folder) = start("turn")?;
    session.send("build")?;
    let events = until(&mut session, |event| {
        matches!(event, Event::PermissionRequest { .. })
    });
    assert!(
        matches!(
            events.as_slice(),
            [
                Event::Started { failed_servers, .. },
                Event::TextDelta(_),
                Event::ToolUse { .. },
                Event::PermissionRequest { id, .. },
            ] if failed_servers == &["atlascraft"] && id == "p1"
        ),
        "{events:?}"
    );
    session.answer("p1", Decision::Allow)?;
    assert!(matches!(
        session.answer("p1", Decision::Allow),
        Err(ChatError::UnknownRequest(_))
    ));
    let events = until(&mut session, turn_end);
    assert!(
        matches!(
            events.as_slice(),
            [
                Event::ToolResult { failed: false, .. },
                Event::TurnEnd(TurnOutcome::Completed),
            ]
        ),
        "{events:?}"
    );

    // An approval returns the input of the request, and the agent got the MCP server.
    let input = fs::read_to_string(folder.join("input.log"))?;
    assert!(input.contains(r#""updatedInput":{"radius":8}"#), "{input}");
    let args = fs::read_to_string(folder.join("args.log"))?;
    assert!(args.contains("--automation-write-root"), "{args}");
    Ok(())
}

#[test]
fn model_and_interrupt_are_confirmed_and_a_crash_is_reported() -> Outcome {
    let (mut session, _) = start("control")?;
    session.set_model("opus")?;
    let events = until(&mut session, |event| {
        matches!(event, Event::ModelChanged(_))
    });
    assert_eq!(events, [Event::ModelChanged("opus".to_owned())]);

    session.send("wait")?;
    session.interrupt()?;
    let events = until(&mut session, turn_end);
    assert_eq!(events, [Event::TurnEnd(TurnOutcome::Interrupted)]);

    session.send("signed out")?;
    let events = until(&mut session, turn_end);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NotLoggedIn, Event::TurnEnd(TurnOutcome::Failed(_))]
        ),
        "{events:?}"
    );

    session.send("crash")?;
    let events = until(&mut session, |event| matches!(event, Event::Exited { .. }));
    assert_eq!(
        events,
        [Event::Exited {
            error: Some("something broke".to_owned())
        }]
    );
    session.stop();
    assert!(matches!(session.send("build"), Err(ChatError::Ended)));
    Ok(())
}
