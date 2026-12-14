//! What Agent HUD's call-note hook (`--call-note-hook`) leaves the app: which
//! session of a client whose calls and environment name no session is calling
//! one of the messaging tools. The client's own `PreToolUse` payload says
//! both — the session and the arguments the relay is about to be asked with —
//! and the note waits in the hook channel's `calls/<pid>/` beside the
//! observers' notes, under each process that may have started the relay.
//! `hooks::mailbox` reads the one the relay's parent names. Nothing is ever
//! guessed: a note is the client's own word, read only for the call it
//! describes.
use crate::os::ProcessAncestor;
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// The messaging tools a caller is needed for; the descriptors' matcher runs
/// the hook for these alone.
const TOOLS: &[&str] = &["send_message", "start_session"];
/// Notes older than this are pruned when the next one is written: no reader
/// looks past the call that just began, and the folder stays small.
const PRUNE_AFTER: i64 = 600_000;

fn millis(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The messaging tool a payload's `tool_name` names: the client may carry the
/// MCP server's name in front (`mcp__agent-hud__send_message`), and the relay
/// is asked with the bare name.
fn tool(name: &str) -> Option<&'static str> {
    let bare = name.rsplit("__").next()?;
    TOOLS.iter().copied().find(|&candidate| candidate == bare)
}

/// Writes the note for `payload`, a `PreToolUse` of a messaging tool, under
/// each process that may have started the relay. A payload of another event,
/// a tool that sends nothing, or a session the payload does not name safely,
/// writes nothing.
pub(super) fn record(
    data: &Path,
    source: &str,
    payload: &Value,
    parents: &dyn Fn() -> Vec<ProcessAncestor>,
    now: SystemTime,
) {
    if payload["hook_event_name"] != "PreToolUse" {
        return;
    }
    let Some(tool) = payload["tool_name"].as_str().and_then(tool) else {
        return;
    };
    let Some(raw) = payload["session_id"]
        .as_str()
        .filter(|id| crate::claude_plugin::valid_name(id))
    else {
        return;
    };
    let at = millis(now);
    let note = json!({
        "tool": tool,
        "arguments": payload["tool_input"].clone(),
        "sessionId": agent_hud_agents::hooks::session_id(source, raw),
        "at": at,
    });
    let mut pids = super::entry::ancestor_pids(&parents());
    pids.dedup();
    for pid in pids {
        let folder = data.join("hook-channel/calls").join(pid.to_string());
        prune(&folder, at);
        // plain directory
        if fs::create_dir_all(&folder).is_ok() {
            let name = format!("note-{at}-{}.json", std::process::id());
            let _ = fs::write(folder.join(name), note.to_string());
        }
    }
}

/// Removes every note for the `(tool, session)` pair a `PostToolUse` names,
/// from every process's calls folder. The `record()` wrote them with the
/// session id already prefixed (e.g. `"workbuddy:conv-3"`), so we match
/// on the fully qualified id.
pub(super) fn clear(data: &Path, source: &str, payload: &Value) {
    let Some(tool) = payload["tool_name"].as_str().and_then(tool) else {
        return;
    };
    let Some(raw) = payload["session_id"]
        .as_str()
        .filter(|id| crate::claude_plugin::valid_name(id))
    else {
        return;
    };
    let session = agent_hud_agents::hooks::session_id(source, raw);
    let calls = data.join("hook-channel/calls");
    let Ok(read) = fs::read_dir(&calls) else {
        return;
    };
    for entry in read.flatten() {
        let folder = entry.path();
        if !folder.is_dir() {
            continue;
        }
        let Ok(notes) = fs::read_dir(&folder) else {
            continue;
        };
        for note in notes.flatten() {
            let path = note.path();
            let matched = path.extension().is_some_and(|ext| ext == "json")
                && fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|n| {
                        n["tool"].as_str() == Some(tool)
                            && n["sessionId"].as_str() == Some(&session)
                    });
            if matched {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// Takes the notes of `folder` that no reader can look for anymore.
fn prune(folder: &Path, now: i64) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let stale = path.extension().is_some_and(|ext| ext == "json")
            && fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|note| note["at"].as_i64())
                .is_some_and(|at| now - at > PRUNE_AFTER);
        if stale {
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    /// The hook's own process, its parent and grandparent: the note goes
    /// under each.
    fn ancestors() -> Vec<ProcessAncestor> {
        let mine = std::process::id();
        vec![
            ProcessAncestor {
                pid: Some(mine),
                executable: "hook".into(),
                arguments: vec![],
                bundle: None,
            },
            ProcessAncestor {
                pid: Some(5759),
                executable: "app-helper".into(),
                arguments: vec![],
                bundle: None,
            },
            ProcessAncestor {
                pid: Some(5777),
                executable: "app".into(),
                arguments: vec![],
                bundle: None,
            },
        ]
    }

    fn none() -> Vec<ProcessAncestor> {
        Vec::new()
    }

    fn wrote(data: &Path, pid: u32) -> Vec<Value> {
        let folder = data.join("hook-channel/calls").join(pid.to_string());
        match fs::read_dir(&folder) {
            Ok(entries) => entries
                .flatten()
                .filter_map(|entry| fs::read(entry.path()).ok())
                .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
                .collect(),
            Err(_) => vec![],
        }
    }

    fn record_at(data: &Path, parents: &dyn Fn() -> Vec<ProcessAncestor>, payload: Value) {
        record(
            data,
            "workbuddy",
            &payload,
            parents,
            SystemTime::UNIX_EPOCH + Duration::from_millis(1_760_000_000_000),
        );
    }

    #[test]
    fn a_messaging_call_leaves_its_session_under_every_process_that_may_have_started_the_relay() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let arguments = json!({"to":"workbuddy:other","text":"hi"});
        record_at(
            &data,
            &ancestors,
            json!({"hook_event_name":"PreToolUse","session_id":"conv-3","tool_name":"mcp__agent-hud__send_message","tool_input":arguments,"cwd":"/w"}),
        );
        for pid in [std::process::id(), 5759, 5777] {
            let notes = wrote(&data, pid);
            assert_eq!(notes.len(), 1, "pid {pid}");
            assert_eq!(notes[0]["tool"], "send_message");
            assert_eq!(notes[0]["arguments"], arguments);
            assert_eq!(notes[0]["sessionId"], "workbuddy:conv-3");
            assert_eq!(notes[0]["at"], 1_760_000_000_000i64);
        }
    }

    #[test]
    fn a_tool_that_sends_nothing_or_a_session_it_does_not_name_safely_writes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        for payload in [
            // Another tool, however the client names it.
            json!({"hook_event_name":"PreToolUse","session_id":"conv-3","tool_name":"mcp__agent-hud__get_hud","tool_input":{}}),
            json!({"hook_event_name":"PreToolUse","session_id":"conv-3","tool_name":"Read","tool_input":{}}),
            // Not the tool event at all.
            json!({"hook_event_name":"Stop","session_id":"conv-3"}),
            // A session the payload leaves out, or one unsafe as a file name.
            json!({"hook_event_name":"PreToolUse","tool_name":"send_message","tool_input":{}}),
            json!({"hook_event_name":"PreToolUse","session_id":"../../conv","tool_name":"send_message","tool_input":{}}),
            json!({"hook_event_name":"PreToolUse","session_id":"","tool_name":"send_message","tool_input":{}}),
        ] {
            record_at(&data, &ancestors, payload);
        }
        assert!(wrote(&data, std::process::id()).is_empty());
        assert!(wrote(&data, 5759).is_empty());
    }

    #[test]
    fn a_start_session_call_is_noted_the_same_way_and_no_ancestors_write_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        record_at(
            &data,
            &none,
            json!({"hook_event_name":"PreToolUse","session_id":"conv-3","tool_name":"start_session","tool_input":{}}),
        );
        // No ancestor process: nothing to name the note under.
        assert!(wrote(&data, std::process::id()).is_empty());
        record_at(
            &data,
            &ancestors,
            json!({"hook_event_name":"PreToolUse","session_id":"conv-3","tool_name":"start_session","tool_input":{"text":"hello"},"cwd":"/w"}),
        );
        for pid in [std::process::id(), 5759, 5777] {
            let notes = wrote(&data, pid);
            assert_eq!(notes.len(), 1, "pid {pid}");
            assert_eq!(notes[0]["tool"], "start_session");
            assert_eq!(notes[0]["sessionId"], "workbuddy:conv-3");
        }
    }

    #[test]
    fn an_old_note_leaves_when_the_next_one_is_written() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let folder = data.join("hook-channel/calls/5759");
        fs::create_dir_all(&folder).unwrap(); // plain directory
        let old = folder.join("old.json");
        let fresh = folder.join("fresh.json");
        fs::write(
            &old,
            json!({"tool":"send_message","arguments":{},"sessionId":"workbuddy:a","at":1_759_940_000_000i64}).to_string(),
        )
        .unwrap();
        fs::write(
            &fresh,
            json!({"tool":"send_message","arguments":{},"sessionId":"workbuddy:b","at":1_759_999_400_000i64}).to_string(),
        )
        .unwrap();
        record_at(
            &data,
            &ancestors,
            json!({"hook_event_name":"PreToolUse","session_id":"conv-3","tool_name":"send_message","tool_input":{}}),
        );
        assert!(!old.exists());
        assert!(fresh.exists());
        assert_eq!(wrote(&data, 5759).len(), 2);
    }
}
