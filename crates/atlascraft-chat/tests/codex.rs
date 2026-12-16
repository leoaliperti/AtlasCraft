//! The Codex adapter against a fake CLI. The fake is a shell script.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use atlascraft_chat::{
    ChatError, ChatSession, Decision, Event, McpServer, Options, Provider, TurnOutcome,
};

type Outcome = Result<(), Box<dyn std::error::Error>>;

fn fake() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-codex.sh")
}

fn folder(name: &str) -> Result<PathBuf, std::io::Error> {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    // Logs of an earlier run; they may not be there.
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

fn start(name: &str) -> Result<(Box<dyn ChatSession>, PathBuf), ChatError> {
    let folder = folder(name)?;
    let mcp = McpServer::atlascraft("atlascraft-cli".into(), &[], std::slice::from_ref(&folder))?;
    let session = Provider::Codex.start(Options {
        program: fake(),
        folder: folder.clone(),
        model: None,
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
fn a_turn_with_a_map_tool_waits_for_the_user() -> Outcome {
    let (mut session, folder) = start("codex-turn")?;
    // Sent before the thread exists.
    session.send("build")?;
    let events = until(&mut session, |event| {
        matches!(event, Event::PermissionRequest { .. })
    });
    let [
        Event::Started { failed_servers, .. },
        Event::TextDelta(_),
        Event::ToolUse { name, .. },
        Event::PermissionRequest { id, tool, .. },
    ] = events.as_slice()
    else {
        return Err(format!("{events:?}").into());
    };
    assert_eq!(failed_servers, &["atlascraft"]);
    assert_eq!(tool, name);
    session.answer(id, Decision::Allow)?;
    assert!(matches!(
        session.answer(id, Decision::Allow),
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

    // The answer carries the server's own id, and the user's other servers are off.
    let input = fs::read_to_string(folder.join("input.log"))?;
    assert!(input.contains(r#""id":7"#), "{input}");
    let args = fs::read_to_string(folder.join("args.log"))?;
    assert!(args.contains("mcp_servers.mine.enabled=false"), "{args}");
    assert!(!args.contains("atlascraft.enabled=false"), "{args}");
    assert!(args.contains("--automation-write-root"), "{args}");
    Ok(())
}

#[test]
fn model_and_interrupt_reach_the_turn_and_a_crash_is_reported() -> Outcome {
    let (mut session, folder) = start("codex-control")?;
    session.set_model("m1")?;
    // Stopped before the turn has an id.
    session.send("wait")?;
    session.interrupt()?;
    let events = until(&mut session, turn_end);
    assert!(events.contains(&Event::ModelChanged("m1".to_owned())));
    assert_eq!(
        events.last(),
        Some(&Event::TurnEnd(TurnOutcome::Interrupted))
    );
    let input = fs::read_to_string(folder.join("input.log"))?;
    assert!(input.contains(r#""model":"m1""#), "{input}");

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

#[test]
fn hidden_models_are_not_offered() -> Outcome {
    let models = Provider::Codex.models(&fake(), &folder("codex-models")?)?;
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["m1"]);
    Ok(())
}
