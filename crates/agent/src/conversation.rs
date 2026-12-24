//! The model conversation, rebuilt from the step log at every turn.

use std::collections::{HashSet, VecDeque};

use basile_connectors::llm::Completion;
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// A step of the log: its kind and its payload.
pub type Step = (String, Value);

/// One tool call the model asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// The calls of a model reply; one the provider left without an id gets its position.
pub fn calls_of(completion: &Completion) -> Vec<Call> {
    completion
        .tool_calls
        .iter()
        .enumerate()
        .map(|(i, call)| Call {
            id: if call.id.is_empty() {
                format!("call_{i}")
            } else {
                call.id.clone()
            },
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        })
        .collect()
}

/// The arguments of a call; `None` when the model did not write a JSON object.
pub fn arguments_of(call: &Call) -> Option<Value> {
    if call.arguments.trim().is_empty() {
        return Some(json!({}));
    }
    serde_json::from_str::<Value>(&call.arguments)
        .ok()
        .filter(Value::is_object)
}

/// Calls of the last assistant step that have no answer step yet.
pub fn pending_calls(steps: &[(String, Value)]) -> Vec<Call> {
    let Some(at) = steps.iter().rposition(|(kind, _)| kind == "assistant") else {
        return Vec::new();
    };
    let answered: Vec<&str> = steps[at + 1..]
        .iter()
        .filter(|(kind, _)| {
            matches!(
                kind.as_str(),
                "tool_result" | "tool_error" | "rejected" | "repeat" | "memory" | "brief"
            )
        })
        .filter_map(|(_, payload)| payload["call_id"].as_str())
        .collect();
    steps[at].1["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .filter_map(|c| {
                    let id = c["id"].as_str()?;
                    Some(Call {
                        id: id.to_string(),
                        name: c["name"].as_str().unwrap_or_default().to_string(),
                        arguments: c["arguments"].as_str().unwrap_or_default().to_string(),
                    })
                })
                .filter(|call| !answered.contains(&call.id.as_str()))
                .collect()
        })
        .unwrap_or_default()
}

/// The asked-at time in the asker's zone, None without a valid offset.
pub fn asked_local(payload: &Value) -> Option<String> {
    let at = payload["asked_at"].as_str()?;
    // ponytail: the asker's offset at ask time; a question about a date across a DST change
    // is an hour off, a zone name and a tz database fix it if that matters.
    payload["utc_offset"]
        .as_i64()
        .filter(|m| (-840..=840).contains(m))
        .and_then(|m| UtcOffset::from_whole_seconds(m as i32 * 60).ok())
        .and_then(|offset| {
            let dt = OffsetDateTime::parse(at, &Rfc3339).ok()?;
            dt.to_offset(offset)
                .replace_nanosecond(0)
                .ok()?
                .format(&Rfc3339)
                .ok()
        })
}

/// The user message of a turn: the question, then what the platform knows about asking it. Every
/// part is frozen in the step, so the message never changes and the prompt cache keeps hitting.
fn question_text(payload: &Value) -> String {
    let part = |key: &str| payload[key].as_str().filter(|s| !s.is_empty());
    let mut out = part("text").unwrap_or_default().to_string();
    if let Some(at) = part("asked_at") {
        out.push_str(&format!("\n\nIt is now {at} (UTC)"));
        if let Some(local) = asked_local(payload) {
            out.push_str(&format!(
                ", {local} for the person asking: a time they give without a zone is in theirs, and so are the times of your answer"
            ));
        }
        out.push('.');
    }
    let sources: Vec<&str> = payload["connectors"]
        .as_array()
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if sources.is_empty() {
        out.push_str("\nNo source is enabled for this question: if it needs data from a system, say that sources are enabled in the Connectors panel.");
    } else {
        out.push_str(&format!("\nSources enabled: {}.", sources.join(", ")));
    }
    for section in ["map", "leads"].into_iter().filter_map(part) {
        out.push_str("\n\n");
        out.push_str(section);
    }
    out
}

/// Rebuild the messages of one run from its steps; `evidence` gives what the model reads for a
/// stored result.
pub fn messages<'a>(steps: &[Step], evidence: &impl Fn(i64) -> &'a str) -> Vec<Value> {
    steps
        .iter()
        .filter_map(|(kind, payload)| message(kind, payload, evidence))
        .collect()
}

fn message<'a>(kind: &str, payload: &Value, evidence: &impl Fn(i64) -> &'a str) -> Option<Value> {
    let text = |key: &str| payload[key].as_str().unwrap_or_default();
    let id = payload["evidence_id"].as_i64().unwrap_or_default();
    let say = |role: &str, content: &str| Some(json!({ "role": role, "content": content }));
    let content = match kind {
        "question" => return say("user", &question_text(payload)),
        "conclusion" => return say("assistant", text("text")),
        "assistant" => return assistant(payload),
        "tool_result" => evidence(id).to_string(),
        "repeat" => format!("You already made this call: see E-{id}."),
        "tool_error" => format!("Error: {}", text("message")),
        "rejected" => format!("Refused: {}", text("reason")),
        "notice" | "memory" | "brief" => text("text").to_string(),
        _ => return None,
    };
    match payload["call_id"].as_str() {
        Some(call) => Some(json!({ "role": "tool", "tool_call_id": call, "content": content })),
        None => say("user", &content),
    }
}

/// An empty reply without a call is left out: some providers refuse an empty message.
fn assistant(payload: &Value) -> Option<Value> {
    let content = payload["content"].as_str().unwrap_or_default();
    let calls: Vec<Value> = payload["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|call| {
            json!({
                "id": call["id"],
                "type": "function",
                "function": { "name": call["name"], "arguments": call["arguments"] },
            })
        })
        .collect();
    if calls.is_empty() {
        return (!content.trim().is_empty())
            .then(|| json!({ "role": "assistant", "content": content }));
    }
    Some(json!({ "role": "assistant", "content": content, "tool_calls": calls }))
}

/// The messages of a finished run, ahead of a later one. Its notices are left out: replayed, "no
/// more source calls" would bind the next run too.
pub fn earlier_turn<'a>(steps: &[Step], evidence: &impl Fn(i64) -> &'a str) -> Vec<Value> {
    let kept: Vec<Step> = steps
        .iter()
        .filter(|(kind, _)| kind != "notice")
        .cloned()
        .collect();
    close_orphans(messages(&kept, evidence))
}

/// Give every tool call of an earlier turn that never got a result a fixed answer, right after
/// its assistant message: the chat API rejects a dangling call, and a fixed text replays
/// identically.
pub fn close_orphans(messages: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        let is_tool = message["role"] == "tool";
        if !is_tool {
            flush_open(&mut open, &mut out);
        }
        if is_tool {
            let id = message["tool_call_id"].as_str().unwrap_or_default();
            open.retain(|o| o != id);
        } else if let Some(calls) = message["tool_calls"].as_array() {
            open = calls
                .iter()
                .filter_map(|c| c["id"].as_str().map(String::from))
                .collect();
        }
        out.push(message);
    }
    flush_open(&mut open, &mut out);
    out
}

fn flush_open(open: &mut Vec<String>, out: &mut Vec<Value>) {
    out.extend(open.drain(..).map(|id| {
        json!({ "role": "tool", "tool_call_id": id, "content": "Not run: the turn ended before this call." })
    }));
}

/// The evidence whose result is shown as its short digest so the conversation stays under `limit`
/// characters. `size` gives the characters of an evidence in full and as a digest.
///
/// When a result passes the limit, the oldest ones fold until half of it is free; results the
/// model has not read yet fold only as far as the limit itself requires. The outcome depends on
/// the steps alone, so a resumed run rebuilds the same messages, and it changes only when the
/// limit is passed again, so the prompt cache holds in between.
// ponytail: only tool results fold; a run whose digests and own text alone pass the limit ends in
// a model error. Summarising the oldest turns with the model is the next step if it happens.
pub fn folded<'a>(
    steps: impl Iterator<Item = &'a (String, Value)>,
    size: impl Fn(i64) -> (usize, usize),
    limit: usize,
) -> HashSet<i64> {
    let mut open: VecDeque<i64> = VecDeque::new();
    let mut read = 0;
    let mut total = 0;
    let mut folded = HashSet::new();
    for (kind, payload) in steps {
        match kind.as_str() {
            "tool_result" => {
                let id = payload["evidence_id"].as_i64().unwrap_or_default();
                total += size(id).0;
                open.push_back(id);
            }
            _ => total += payload.to_string().len(),
        }
        if matches!(kind.as_str(), "assistant" | "conclusion") {
            read = open.len();
        }
        if total <= limit {
            continue;
        }
        while let Some(id) = open.front().copied() {
            if total <= if read > 0 { limit / 2 } else { limit } {
                break;
            }
            open.pop_front();
            read = read.saturating_sub(1);
            let (full, digest) = size(id);
            total -= full.saturating_sub(digest);
            folded.insert(id);
        }
    }
    folded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_results_fold_first_and_unread_ones_last() {
        let result = |id: i64| step("tool_result", json!({ "evidence_id": id }));
        let ask = || step("assistant", json!({}));
        let size = |_| (100, 10);
        let run = |steps: &[(String, Value)], limit| {
            let mut ids: Vec<i64> = folded(steps.iter(), size, limit).into_iter().collect();
            ids.sort_unstable();
            ids
        };
        let mut steps = vec![result(1), ask(), result(2), ask(), result(3), ask()];
        assert!(run(&steps, 350).is_empty());

        // The fourth passes the limit: the read ones fold down to half, the new one stays whole.
        steps.push(result(4));
        assert_eq!(run(&steps, 350), [1, 2, 3]);

        // The fold is stable: what comes next does not change it until the limit is passed again.
        steps.extend([ask(), result(5)]);
        assert_eq!(run(&steps, 350), [1, 2, 3]);

        // A batch larger than the limit folds only what it must.
        let batch = [ask(), result(1), result(2), result(3), result(4)];
        assert_eq!(run(&batch, 350), [1]);
    }

    #[test]
    fn orphan_tool_calls_are_closed() {
        let call = |id: &str| json!({ "id": id, "type": "function", "function": { "name": "n", "arguments": "{}" } });
        let assistant =
            json!({ "role": "assistant", "content": "", "tool_calls": [call("a"), call("b")] });
        let answered = json!({ "role": "tool", "tool_call_id": "a", "content": "ok" });
        let user = json!({ "role": "user", "content": "next" });

        let out = close_orphans(vec![assistant.clone(), answered.clone(), user.clone()]);
        assert_eq!(
            out,
            vec![
                assistant.clone(),
                answered.clone(),
                json!({ "role": "tool", "tool_call_id": "b", "content": "Not run: the turn ended before this call." }),
                user.clone(),
            ]
        );

        let b = json!({ "role": "tool", "tool_call_id": "b", "content": "ok" });
        let full = vec![assistant, answered, b, user];
        assert_eq!(close_orphans(full.clone()), full);
    }

    fn step(kind: &str, payload: Value) -> (String, Value) {
        (kind.to_string(), payload)
    }
}
