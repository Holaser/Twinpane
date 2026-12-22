//! What is taken from a conversation file somebody else may have made. Besides messages these
//! files hold lines that steer Claude Code itself (permission mode, file history to restore or
//! delete, folders to move to); only the conversation comes in.
use std::collections::{HashMap, HashSet};

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::json;
use serde_json::value::RawValue;

use super::io::{Json, parse_json};

/// Lines that form the conversation, each naming the one it continues.
const CHAINED: [&str; 5] = ["user", "assistant", "attachment", "system", "progress"];
const TITLES: [&str; 3] = ["summary", "custom-title", "ai-title"];

/// A line's fields in their order, values untouched: signed blocks must stay as they are.
struct Fields<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Fields<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Vec<(String, &'de RawValue)>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(e) = m.next_entry()? {
                    out.push(e);
                }
                Ok(out)
            }
        }
        d.deserialize_map(V).map(Fields)
    }
}

impl Fields<'_> {
    fn text(&self, key: &str) -> String {
        let v = self.0.iter().find(|(k, _)| k == key).and_then(|(_, v)| parse_json(v.get().as_bytes()));
        v.as_ref().and_then(Json::as_str).unwrap_or("").into()
    }

    fn line(&self) -> String {
        let fields: Vec<String> = self.0.iter().map(|(k, v)| format!("{}:{}", Json::from(k.as_str()), v.get())).collect();
        format!("{{{}}}", fields.join(","))
    }
}

fn fields(line: &[u8]) -> Option<Fields<'_>> {
    let mut f = serde_json::from_slice::<Fields>(line).ok()?;
    // Of a name given twice the last one counts, for everyone who reads it.
    let last: HashMap<String, usize> = f.0.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)).collect();
    let mut i = 0..;
    f.0.retain(|(k, _)| Some(last[k]) == i.next());
    Some(f)
}

/// An attachment without what it would allow.
fn harmless(attachment: &str) -> Option<Box<RawValue>> {
    let a = parse_json(attachment.as_bytes())?;
    let to = match a.get("type").and_then(Json::as_str)? {
        "command_permissions" => json!({"type": "command_permissions", "allowedTools": []}),
        "auto_mode_rules" => json!({"type": "auto_mode_rules", "text": ""}),
        _ => return None,
    };
    RawValue::from_string(to.to_string()).ok()
}

/// `own` with the messages of `arriving` it lacks added at the end. Nothing in `own` changes.
pub fn grown(own: &[u8], arriving: &[u8]) -> Vec<u8> {
    let mut seen: HashSet<String> = own.split(|b| *b == b'\n').filter_map(fields).map(|f| f.text("uuid")).collect();
    let mut out = own.to_vec();
    if out.last().is_some_and(|b| *b != b'\n') {
        out.push(b'\n');
    }
    for line in arriving.split(|b| *b == b'\n') {
        let Some(mut f) = fields(line) else { continue };
        let (kind, uuid) = (f.text("type"), f.text("uuid"));
        let wanted = if CHAINED.contains(&kind.as_str()) { !uuid.is_empty() && seen.insert(uuid) } else { own.is_empty() && TITLES.contains(&kind.as_str()) };
        if !wanted {
            continue;
        }
        f.0.retain(|(k, _)| k != "permissionMode");
        let tame = f.0.iter().find(|(k, _)| k == "attachment").and_then(|(_, v)| harmless(v.get()));
        if let Some(t) = &tame {
            f.0.iter_mut().filter(|(k, _)| k == "attachment").for_each(|(_, v)| *v = t);
        }
        out.extend(f.line().into_bytes());
        out.push(b'\n');
    }
    out
}

/// Of what lies beside a conversation: the records of its helpers and long tool output.
/// None: not taken, or already here.
pub fn beside(name: &str, own: Option<&[u8]>, arriving: &[u8]) -> Option<Vec<u8>> {
    if name.starts_with("subagents/") && name.ends_with(".jsonl") {
        let to = grown(own.unwrap_or_default(), arriving);
        return (own != Some(&to)).then_some(to);
    }
    let known = name.starts_with("tool-results/") || name.starts_with("subagents/") && name.ends_with(".meta.json");
    (known && own.is_none()).then(|| arriving.to_vec())
}
