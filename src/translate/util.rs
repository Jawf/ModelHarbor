use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

pub fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}
pub fn trim_str(v: &Value, k: &str) -> String {
    str_of(v, k).trim().to_owned()
}
#[allow(dead_code)]
pub fn obj_of(v: &Value) -> Option<&Map<String, Value>> {
    v.as_object()
}
pub fn canonical_tool_name(name: &str) -> String {
    name.trim().trim_start_matches('_').to_lowercase()
}
pub fn fix_json(input: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let (mut in_double, mut in_single, mut escaped) = (false, false, false);
    while i < chars.len() {
        let r = chars[i];
        if in_double {
            out.push(r);
            if escaped {
                escaped = false;
            } else if r == '\\' {
                escaped = true;
            } else if r == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if escaped {
                escaped = false;
                match r {
                    'n' | 'r' | 't' | 'b' | 'f' | '/' | '"' => {
                        out.push('\\');
                        out.push(r);
                    }
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push('\''),
                    'u' => {
                        out.push_str("\\u");
                        let mut k = 0;
                        while k < 4 && i + 1 < chars.len() {
                            let p = chars[i + 1];
                            if p.is_ascii_hexdigit() {
                                out.push(p);
                                i += 1;
                                k += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    _ => {
                        out.push('\\');
                        out.push(r);
                    }
                }
                i += 1;
                continue;
            }
            if r == '\\' {
                escaped = true;
            } else if r == '\'' {
                out.push('"');
                in_single = false;
            } else if r == '"' {
                out.push_str("\\\"");
            } else {
                out.push(r);
            }
            i += 1;
            continue;
        }
        if r == '"' {
            in_double = true;
            out.push(r);
        } else if r == '\'' {
            in_single = true;
            out.push('"');
        } else {
            out.push(r);
        }
        i += 1;
    }
    if in_single {
        out.push('"');
    }
    out
}

pub fn is_attribution(text: &str) -> bool {
    text.trim_start().starts_with("x-anthropic-billing-header:")
}

pub fn sanitize_claude_tool_id(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("toolu_{now}_{n}")
    } else {
        s
    }
}

pub fn tool_name_map_from_claude(raw: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(tools) = raw.get("tools").and_then(Value::as_array) {
        for t in tools {
            let name = if !trim_str(t, "name").is_empty() {
                trim_str(t, "name")
            } else {
                t.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            };
            if name.is_empty() {
                continue;
            }
            let key = canonical_tool_name(&name);
            if !key.is_empty() {
                out.entry(key).or_insert(name);
            }
        }
    }
    out
}
pub fn map_tool_name(map: &HashMap<String, String>, name: &str) -> String {
    if name.is_empty() {
        return name.to_owned();
    }
    map.get(&canonical_tool_name(name))
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| name.to_owned())
}

#[allow(dead_code)]
pub fn normalize_chat_image_detail(raw: Option<&Value>) -> (String, bool) {
    match raw {
        None => (String::new(), true),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "low" | "high" => (s.trim().to_ascii_lowercase(), true),
            "original" => ("high".into(), true),
            _ => (String::new(), true),
        },
        Some(_) => (String::new(), false),
    }
}

pub fn claude_system_text_parts(system: &Value) -> Vec<String> {
    let mut out = vec![];
    match system {
        Value::String(s) => {
            if !s.trim().is_empty() && !is_attribution(s) {
                out.push(s.clone());
            }
        }
        Value::Array(a) => {
            for item in a {
                let Some(o) = item.as_object() else { continue };
                if o.get("type").and_then(Value::as_str) != Some("text") {
                    continue;
                }
                let t = o.get("text").and_then(Value::as_str).unwrap_or("");
                if !t.is_empty() && !is_attribution(t) {
                    out.push(t.to_owned());
                }
            }
        }
        _ => {}
    }
    out
}
pub fn claude_system_reminder_text(content: &Value) -> Option<String> {
    let parts = claude_system_text_parts(content);
    if parts.is_empty() {
        return None;
    }
    let text = parts.join("\n");
    if text.trim().is_empty() {
        return None;
    }
    Some(format!("<system-reminder>\n{text}\n</system-reminder>"))
}

pub fn get_thinking_text(part: &Value) -> String {
    if let Some(s) = part.get("text").and_then(Value::as_str) {
        return s.to_owned();
    }
    let Some(t) = part.get("thinking") else {
        return String::new();
    };
    if let Some(s) = t.as_str() {
        return s.to_owned();
    }
    if let Some(o) = t.as_object() {
        if let Some(s) = o.get("text").and_then(Value::as_str) {
            return s.to_owned();
        }
        if let Some(s) = o.get("thinking").and_then(Value::as_str) {
            return s.to_owned();
        }
    }
    String::new()
}

pub fn convert_budget_to_level(budget: i64) -> Option<&'static str> {
    Some(match budget {
        i64::MIN..=-2 => return None,
        -1 => "auto",
        0 => "none",
        1..=512 => "minimal",
        513..=1024 => "low",
        1025..=8192 => "medium",
        8193..=24576 => "high",
        _ => "xhigh",
    })
}

pub fn has_unsupported_unicode_property_escape(pattern: &str) -> bool {
    let b = pattern.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        if i + 1 >= b.len() {
            break;
        }
        let next = b[i + 1];
        if (next == b'p' || next == b'P') && i + 2 < b.len() && b[i + 2] == b'{' {
            return true;
        }
        if next == b'0' {
            return true;
        }
        i += 2;
    }
    false
}

const SCHEMA_MAP_KEYS: [&str; 5] = [
    "properties",
    "$defs",
    "definitions",
    "dependentSchemas",
    "dependencies",
];
const SCHEMA_VALUE_KEYS: [&str; 16] = [
    "items",
    "prefixItems",
    "contains",
    "additionalProperties",
    "propertyNames",
    "unevaluatedProperties",
    "unevaluatedItems",
    "additionalItems",
    "contentSchema",
    "anyOf",
    "oneOf",
    "allOf",
    "not",
    "if",
    "then",
    "else",
];

pub fn normalize_object_schema_properties(schema: Value) -> Value {
    match schema {
        Value::Bool(true) => json!({}),
        Value::Bool(false) => Value::Bool(false),
        Value::Array(a) => Value::Array(a.into_iter().map(normalize_object_schema_properties).collect()),
        Value::Object(mut m) => {
            if m.get("type").and_then(Value::as_str) == Some("object")
                && !m.contains_key("properties")
            {
                m.insert("properties".into(), json!({}));
            }
            if let Some(Value::String(p)) = m.get("pattern") {
                if has_unsupported_unicode_property_escape(p) {
                    m.remove("pattern");
                }
            }
            if let Some(Value::Object(pp)) = m.get("patternProperties") {
                let mut next = Map::new();
                for (k, v) in pp.clone() {
                    if !has_unsupported_unicode_property_escape(&k) {
                        next.insert(k, normalize_object_schema_properties(v));
                    }
                }
                m.insert("patternProperties".into(), Value::Object(next));
            }
            for key in SCHEMA_MAP_KEYS {
                if key == "patternProperties" {
                    continue;
                }
                if let Some(Value::Object(map)) = m.get(key) {
                    let next = map
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, normalize_object_schema_properties(v)))
                        .collect();
                    m.insert(key.into(), Value::Object(next));
                }
            }
            for key in SCHEMA_VALUE_KEYS {
                if let Some(v) = m.get(key).cloned() {
                    let normalized = match &v {
                        Value::Bool(true) if key != "additionalProperties" => json!({}),
                        Value::Object(_) | Value::Array(_) => {
                            normalize_object_schema_properties(v.clone())
                        }
                        _ => v.clone(),
                    };
                    if normalized != v {
                        m.insert(key.into(), normalized);
                    }
                }
            }
            Value::Object(m)
        }
        other => other,
    }
}

pub fn collect_reasoning_texts(v: &Value) -> Vec<String> {
    let mut out = vec![];
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Array(a) => {
                for x in a {
                    walk(x, out);
                }
            }
            Value::String(s) => {
                if !s.is_empty() {
                    out.push(s.clone());
                }
            }
            Value::Object(o) => {
                if let Some(s) = o.get("text").and_then(Value::as_str) {
                    if !s.is_empty() {
                        out.push(s.to_owned());
                    }
                    return;
                }
                let raw = v.to_string();
                if !raw.starts_with('{') && !raw.starts_with('[') && !raw.is_empty() {
                    out.push(raw);
                }
            }
            _ => {}
        }
    }
    walk(v, &mut out);
    out
}

pub fn combine_reasoning(existing: &str, incoming: &str) -> String {
    if existing.trim().is_empty() {
        return incoming.to_owned();
    }
    if incoming.trim().is_empty() {
        return existing.to_owned();
    }
    let et = existing.trim();
    let it = incoming.trim();
    if et == "[reasoning unavailable]" {
        return incoming.to_owned();
    }
    if it == "[reasoning unavailable]" || et == it {
        return existing.to_owned();
    }
    format!("{existing}\n\n{incoming}")
}

pub fn valid_json_object_args(s: &str) -> bool {
    let fixed = fix_json(s);
    let trimmed = fixed.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return trimmed == "{}";
    }
    serde_json::from_str::<Value>(trimmed).is_ok_and(|v| v.is_object())
}

pub fn unwrap_custom_tool_input(arguments: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(arguments) {
        if let Some(input) = v.get("input") {
            return match input {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
        }
    }
    arguments.to_owned()
}

pub fn responses_tool_output_text(output: &Value) -> String {
    match output {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let mut out = String::new();
            for item in a {
                if let Some(s) = item.as_str() {
                    out.push_str(s);
                } else if let Some(s) = item.get("text").and_then(Value::as_str) {
                    out.push_str(s);
                } else {
                    out.push_str(&item.to_string());
                }
            }
            out
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn extract_responses_call_id(v: &Value) -> String {
    for key in ["call_id", "tool_call_id", "callId"] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            let s = s.trim();
            if !s.is_empty() {
                return s.to_owned();
            }
        }
    }
    if let Some(id) = v.get("id").and_then(Value::as_str) {
        let id = id.trim();
        if !id.starts_with("fco_") {
            return id.to_owned();
        }
    }
    String::new()
}

pub fn normalize_responses_tool_call_outputs(items: &mut [Value]) {
    if items.is_empty() {
        return;
    }
    let mut explicit_counts: HashMap<String, i64> = HashMap::new();
    for item in items.iter() {
        let kind = str_of(item, "type");
        if matches!(kind.as_str(), "function_call_output" | "custom_tool_call_output") {
            let id = extract_responses_call_id(item);
            if !id.is_empty() {
                *explicit_counts.entry(id).or_default() += 1;
            }
        }
    }
    let mut pending_ids: Vec<String> = vec![];
    let mut pending_names: HashMap<String, String> = HashMap::new();
    let mut i = 0usize;
    while i < items.len() {
        let kind = str_of(&items[i], "type");
        match kind.as_str() {
            "function_call" | "custom_tool_call" => {
                let id = extract_responses_call_id(&items[i]);
                if !id.is_empty() {
                    pending_names.insert(id.clone(), str_of(&items[i], "name"));
                    pending_ids.push(id);
                }
                i += 1;
            }
            "function_call_output" | "custom_tool_call_output" => {
                let start = i;
                while i < items.len()
                    && matches!(
                        str_of(&items[i], "type").as_str(),
                        "function_call_output" | "custom_tool_call_output"
                    )
                {
                    i += 1;
                }
                let end = i;
                if !pending_ids.is_empty() {
                    let n_out = end - start;
                    let mut used = vec![false; n_out];
                    let mut matched: Vec<Option<usize>> = vec![None; pending_ids.len()];
                    for (pi, pid) in pending_ids.iter().enumerate() {
                        for oi in 0..n_out {
                            if !used[oi]
                                && extract_responses_call_id(&items[start + oi]) == *pid
                            {
                                used[oi] = true;
                                matched[pi] = Some(oi);
                                if let Some(c) = explicit_counts.get_mut(pid) {
                                    *c -= 1;
                                }
                                break;
                            }
                        }
                    }
                    for (pi, pid) in pending_ids.iter().enumerate() {
                        if matched[pi].is_some()
                            || explicit_counts.get(pid).copied().unwrap_or(0) > 0
                        {
                            continue;
                        }
                        let expected = pending_names.get(pid).cloned().unwrap_or_default();
                        if expected.is_empty() {
                            continue;
                        }
                        for oi in 0..n_out {
                            if used[oi]
                                || !extract_responses_call_id(&items[start + oi]).is_empty()
                            {
                                continue;
                            }
                            let out_name = trim_str(&items[start + oi], "name");
                            if !out_name.is_empty() && out_name == expected {
                                used[oi] = true;
                                matched[pi] = Some(oi);
                                break;
                            }
                        }
                    }
                    for (pi, pid) in pending_ids.iter().enumerate() {
                        if matched[pi].is_some()
                            || explicit_counts.get(pid).copied().unwrap_or(0) > 0
                        {
                            continue;
                        }
                        let expected = pending_names.get(pid).cloned().unwrap_or_default();
                        for oi in 0..n_out {
                            if used[oi]
                                || !extract_responses_call_id(&items[start + oi]).is_empty()
                            {
                                continue;
                            }
                            let out_name = trim_str(&items[start + oi], "name");
                            if out_name.is_empty()
                                || expected.is_empty()
                                || out_name == expected
                            {
                                used[oi] = true;
                                matched[pi] = Some(oi);
                                break;
                            }
                        }
                    }
                    let mut remaining = vec![];
                    for (pi, pid) in pending_ids.iter().enumerate() {
                        match matched[pi] {
                            Some(oi) => {
                                if str_of(&items[start + oi], "call_id") != *pid {
                                    if let Some(o) = items[start + oi].as_object_mut() {
                                        o.insert("call_id".into(), json!(pid));
                                    }
                                }
                            }
                            None => remaining.push(pid.clone()),
                        }
                    }
                    pending_ids = remaining;
                }
            }
            _ => i += 1,
        }
    }
}

pub fn align_claude_tool_results(content: &Value, tool_use_ids: &[String]) -> Value {
    let Some(parts) = content.as_array() else {
        return content.clone();
    };
    if tool_use_ids.is_empty() {
        return content.clone();
    }
    let mut tool_results = vec![];
    let mut result_indices = vec![];
    for (i, p) in parts.iter().enumerate() {
        if str_of(p, "type") == "tool_result" {
            tool_results.push(p.clone());
            result_indices.push(i);
        }
    }
    if tool_results.len() != tool_use_ids.len() {
        return content.clone();
    }
    let mut used = vec![false; tool_results.len()];
    let mut reordered = vec![];
    for id in tool_use_ids {
        let mut found = None;
        for (ri, r) in tool_results.iter().enumerate() {
            if !used[ri] && !id.is_empty() && str_of(r, "tool_use_id") == *id {
                found = Some(ri);
                break;
            }
        }
        let Some(ri) = found else {
            return content.clone();
        };
        used[ri] = true;
        reordered.push(tool_results[ri].clone());
    }
    let mut ordered = parts.clone();
    for (i, slot) in result_indices.iter().enumerate() {
        ordered[*slot] = reordered[i].clone();
    }
    Value::Array(ordered)
}

pub fn align_openai_tool_call_messages(messages: &mut Vec<Value>, extra_ambiguous: &[String]) {
    if messages.len() <= 1 {
        return;
    }
    struct Assistant {
        msg_index: usize,
        call_ids: Vec<String>,
        invalid_or_empty: bool,
    }
    let mut assistants: Vec<Assistant> = vec![];
    let mut assistant_by_call: HashMap<String, usize> = HashMap::new();
    let mut ambiguous: HashSet<String> = extra_ambiguous
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let mut tool_indices: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, raw) in messages.iter().enumerate() {
        let role = str_of(raw, "role");
        match role.as_str() {
            "assistant" => {
                if let Some(calls) = raw.get("tool_calls").and_then(Value::as_array) {
                    if !calls.is_empty() {
                        let mut call_ids = vec![];
                        let mut empty = false;
                        for tc in calls {
                            let id = str_of(tc, "id");
                            if id.is_empty() {
                                ambiguous.insert(String::new());
                                empty = true;
                                continue;
                            }
                            if assistant_by_call.contains_key(&id) {
                                ambiguous.insert(id.clone());
                            }
                            assistant_by_call.insert(id.clone(), i);
                            call_ids.push(id);
                        }
                        if !call_ids.is_empty() || empty {
                            assistants.push(Assistant {
                                msg_index: i,
                                call_ids,
                                invalid_or_empty: empty,
                            });
                        }
                    }
                }
            }
            "tool" => {
                let id = str_of(raw, "tool_call_id");
                if id.is_empty() {
                    ambiguous.insert(String::new());
                } else {
                    let e = tool_indices.entry(id.clone()).or_default();
                    e.push(i);
                    if e.len() > 1 {
                        ambiguous.insert(id);
                    }
                }
            }
            _ => {}
        }
    }
    if assistants.is_empty() {
        return;
    }
    let mut groups: Vec<(usize, Vec<usize>)> = vec![];
    let mut needs_reorder = false;
    for ast in &assistants {
        if ast.invalid_or_empty {
            continue;
        }
        let mut eligible = true;
        let mut matched = vec![];
        for id in &ast.call_ids {
            if ambiguous.contains(id) {
                eligible = false;
                break;
            }
            let Some(idxs) = tool_indices.get(id) else {
                eligible = false;
                break;
            };
            if idxs.len() != 1 || idxs[0] <= ast.msg_index {
                eligible = false;
                break;
            }
            matched.push(idxs[0]);
        }
        if !eligible {
            continue;
        }
        matched.sort_unstable();
        let adjacent = matched
            .iter()
            .enumerate()
            .all(|(off, idx)| *idx == ast.msg_index + off + 1);
        if !adjacent {
            needs_reorder = true;
            groups.push((ast.msg_index, matched));
        }
    }
    if !needs_reorder {
        return;
    }
    let mut moved: HashSet<usize> = HashSet::new();
    let mut insert: HashMap<usize, Vec<Value>> = HashMap::new();
    for (ast_idx, idxs) in groups {
        let mut list = vec![];
        for idx in idxs {
            moved.insert(idx);
            list.push(messages[idx].clone());
        }
        insert.insert(ast_idx, list);
    }
    let mut out = vec![];
    for (i, m) in messages.iter().enumerate() {
        if moved.contains(&i) {
            continue;
        }
        out.push(m.clone());
        if let Some(tools) = insert.get(&i) {
            out.extend(tools.iter().cloned());
        }
    }
    *messages = out;
}

pub fn extract_openai_usage(v: &Value) -> (i64, i64, i64, i64) {
    let u = v.get("usage").cloned().unwrap_or(Value::Null);
    let n = |x: &Value| x.as_i64().filter(|n| *n > 0);
    let input_tokens = n(&u["prompt_tokens"]).unwrap_or(0).max(0);
    let output = n(&u["completion_tokens"]).unwrap_or(0).max(0);
    let cached = n(&u["prompt_tokens_details"]["cached_tokens"])
        .or_else(|| n(&u["cache_read_input_tokens"]))
        .unwrap_or(0);
    let cache_write = n(&u["prompt_tokens_details"]["cache_write_tokens"])
        .or_else(|| n(&u["prompt_tokens_details"]["cache_creation_tokens"]))
        .or_else(|| n(&u["cache_creation_input_tokens"]))
        .unwrap_or(0);
    let deduct = cached.saturating_add(cache_write);
    let input = if input_tokens >= deduct {
        input_tokens - deduct
    } else {
        0
    };
    (input.max(0), output.max(0), cached.max(0), cache_write.max(0))
}

#[allow(dead_code)]
pub fn openai_usage_fields(v: &Value) -> Option<(i64, i64, i64, i64, i64)> {
    let u = v.get("usage")?;
    if !u.is_object() {
        return None;
    }
    let num = |p: &Value| p.as_i64().filter(|n| *n >= 0);
    let prompt = num(&u["prompt_tokens"]).or_else(|| num(&u["input_tokens"]));
    let completion = num(&u["completion_tokens"]).or_else(|| num(&u["output_tokens"]));
    let cached = num(&u["prompt_tokens_details"]["cached_tokens"])
        .or_else(|| num(&u["input_tokens_details"]["cached_tokens"]))
        .or_else(|| num(&u["cache_read_input_tokens"]));
    let reasoning = num(&u["completion_tokens_details"]["reasoning_tokens"])
        .or_else(|| num(&u["output_tokens_details"]["reasoning_tokens"]))
        .or_else(|| num(&u["reasoning_tokens"]));
    let total = num(&u["total_tokens"]);
    if prompt.is_none() && completion.is_none() && total.is_none() {
        return None;
    }
    Some((
        prompt.unwrap_or(0),
        completion.unwrap_or(0),
        total.unwrap_or_else(|| prompt.unwrap_or(0) + completion.unwrap_or(0)),
        cached.unwrap_or(0),
        reasoning.unwrap_or(0),
    ))
}

pub fn request_model_name(original: &Value, translated: &Value) -> String {
    for raw in [original, translated] {
        for path in ["model", "request.model"] {
            let v = if path == "model" {
                raw.get("model")
            } else {
                raw.get("request").and_then(|r| r.get("model"))
            };
            if let Some(s) = v.and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    return s.to_owned();
                }
            }
        }
    }
    String::new()
}
