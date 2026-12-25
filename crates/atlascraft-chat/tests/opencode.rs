//! The opencode adapter against a fake CLI. The fake is a shell script.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use atlascraft_chat::{
    ChatError, ChatSession, Decision, Event, McpServer, Options, Provider, TurnOutcome,
};
use serde_json::Value;

type Outcome = Result<(), Box<dyn std::error::Error>>;

fn fake() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-opencode.sh")
}

fn folder(name: &str) -> Result<PathBuf, std::io::Error> {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    // Logs of an earlier run; they may not be there.
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

fn start(folder: &Path) -> Result<Box<dyn ChatSession>, ChatError> {
    let roots = [folder.to_owned()];
    let mcp = McpServer::atlascraft("atlascraft-cli".into(), &[], &roots)?;
    Provider::OpenCode.start(Options {
        program: fake(),
        folder: folder.to_owned(),
        model: None,
        mcp: Some(mcp),
        waker: None,
    })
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

fn asks(event: &Event) -> bool {
    matches!(event, Event::PermissionRequest { .. })
}

#[test]
fn a_turn_with_a_map_tool_waits_for_the_user() -> Outcome {
    let folder = folder("opencode-turn")?;
    let mut session = start(&folder)?;
    // Sent before the session exists.
    session.send("build")?;
    let events = until(&mut session, asks);
    let [
        Event::Started { .. },
        Event::TextDelta(_),
        Event::ToolUse { name, input, .. },
        Event::PermissionRequest { id, tool, .. },
    ] = events.as_slice()
    else {
        return Err(format!("{events:?}").into());
    };
    assert_eq!(name, "mcp__atlascraft__stroke");
    assert_eq!(tool, name);
    assert_eq!(input["radius"], 8);
    session.answer(id, Decision::Allow)?;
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

    // The map tools go to the session, and the agent it runs as asks for them.
    let input = fs::read_to_string(folder.join("input.log"))?;
    assert!(input.contains("--automation-write-root"), "{input}");
    let config = fs::read_to_string(folder.join(".opencode/opencode.json"))?;
    let config: Value = serde_json::from_str(&config)?;
    let rules = config["agents"]["atlascraft"]["permissions"]
        .as_array()
        .ok_or("no rules")?;
    // The last matching rule wins: all is denied first, and nothing is allowed unasked.
    assert_eq!(rules[0]["effect"], "deny");
    assert!(rules[1..].iter().all(|rule| rule["effect"] == "ask"));
    assert!(rules.iter().any(|rule| rule["action"] == "atlascraft_*"));
    Ok(())
}

#[test]
fn model_and_interrupt_reach_the_session_and_a_crash_is_reported() -> Outcome {
    let folder = folder("opencode-control")?;
    let mut session = start(&folder)?;
    session.set_model("p/two")?;
    session.send("wait")?;
    let events = until(&mut session, asks);
    assert!(events.contains(&Event::ModelChanged("p/two".to_owned())));
    let Some(Event::PermissionRequest { id, .. }) = events.last() else {
        return Err(format!("{events:?}").into());
    };
    session.interrupt()?;
    assert_eq!(
        until(&mut session, turn_end).last(),
        Some(&Event::TurnEnd(TurnOutcome::Interrupted))
    );
    assert!(matches!(
        session.answer(id, Decision::Allow),
        Err(ChatError::UnknownRequest(_))
    ));
    session.send("signed out")?;
    let events = until(&mut session, turn_end);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NotLoggedIn, Event::TurnEnd(TurnOutcome::Failed(_))]
        ),
        "{events:?}"
    );
    // Read after the fake has answered a later message: the cancelled request is logged by then.
    let input = fs::read_to_string(folder.join("input.log"))?;
    assert!(input.contains(r#""outcome":"cancelled""#), "{input}");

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
fn nothing_is_sent_without_the_permission_rules() -> Outcome {
    let folder = folder("opencode-old")?;
    fs::write(folder.join("old"), "")?;
    let mut session = start(&folder)?;
    session.send("build")?;
    let events = until(&mut session, |event| matches!(event, Event::Exited { .. }));
    assert!(
        matches!(events.first(), Some(Event::Error(_))),
        "{events:?}"
    );
    let input = fs::read_to_string(folder.join("input.log"))?;
    assert!(!input.contains("session/prompt"), "{input}");
    Ok(())
}

#[test]
fn sign_in_and_models_come_from_the_cli() -> Outcome {
    let folder = folder("opencode-models")?;
    assert!(Provider::OpenCode.logged_in(&fake(), &folder)?);
    let models = Provider::OpenCode.models(&fake(), &folder)?;
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["p/one", "p/two"]);
    Ok(())
}
