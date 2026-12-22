//! Conversation affinity key extraction, ported from the Go gateway.
use super::*;

/// Go's util.IsClaudeCodeAttributionSystemText: skips the per-request billing
/// attribution block so it cannot change the session hash every turn.
pub fn is_attribution(text: &str) -> bool {
    text.trim_start()
        .starts_with("x-anthropic-billing-header:")
}

fn anchor_text(content: &Value, fallback_raw_len: bool) -> String {
    match content {
        Value::String(s) => s.trim().to_owned(),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
                if !matches!(typ, "text" | "input_text" | "output_text" | "") {
                    continue;
                }
                let text = match item {
                    Value::String(s) => Some(s.trim()),
                    other => other.get("text").and_then(Value::as_str).map(str::trim),
                };
                if let Some(t) = text.filter(|t| !t.is_empty() && !is_attribution(t)) {
                    parts.push(t.to_owned());
                }
            }
            if !parts.is_empty() {
                return parts.join("\n");
            }
            if fallback_raw_len {
                let raw_len = serde_json::to_string(content).map(|s| s.len()).unwrap_or(0);
                if raw_len > 2 {
                    return format!("rawlen:{raw_len}");
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn extract_anchor(root: &Value) -> (String, String) {
    let mut sys_parts: Vec<String> = Vec::new();
    let mut append_sys = |text: String| {
        let t = text.trim();
        if !t.is_empty() && !is_attribution(t) {
            sys_parts.push(t.to_owned());
        }
    };
    if let Some(s) = root.get("instructions").and_then(Value::as_str) {
        append_sys(s.to_owned());
    }
    match root.get("system") {
        Some(Value::String(s)) => append_sys(s.clone()),
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(s) => append_sys(s.clone()),
                    other if other.get("type").and_then(Value::as_str) == Some("text") => {
                        if let Some(t) = other.get("text").and_then(Value::as_str) {
                            append_sys(t.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let mut first_user = String::new();
    if let Some(messages) = root.get("messages").and_then(Value::as_array) {
        let mut leading_sys = true;
        for m in messages {
            let role = m
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if leading_sys && matches!(role.as_str(), "system" | "developer") {
                if let Some(content) = m.get("content") {
                    append_sys(anchor_text(content, false));
                }
                continue;
            }
            leading_sys = false;
            if role == "user" && first_user.is_empty() {
                if let Some(content) = m.get("content") {
                    first_user = anchor_text(content, true);
                    if !first_user.is_empty() {
                        break;
                    }
                }
            }
        }
    }
    if first_user.is_empty() {
        if let Some(input) = root.get("input") {
            if let Some(s) = input.as_str() {
                first_user = s.trim().to_owned();
            } else if let Some(items) = input.as_array() {
                for item in items {
                    let role = item
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let typ = item
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if role == "user" || (role.is_empty() && typ == "message") {
                        if let Some(content) = item.get("content") {
                            first_user = anchor_text(content, true);
                            if !first_user.is_empty() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    (sys_parts.join("\n"), first_user)
}

pub fn session_key_of_request(headers: &HeaderMap, body: &Value) -> String {
    for h in ["x-conversation-id", "conversation-id"] {
        let v = header(headers, h).trim();
        if !v.is_empty() {
            return format!("cid:{v}");
        }
    }
    session_key_of(body)
}

/// Explicit conversation identifiers and user-scoped anchors may pin an
/// account for 24h (prompt-cache affinity). Bare content anchors without any
/// user scope stay sticky-free so plain identical prompts still balance.
pub fn sticky_key_of_request(headers: &HeaderMap, body: &Value) -> String {
    for h in ["x-conversation-id", "conversation-id"] {
        let v = header(headers, h).trim();
        if !v.is_empty() {
            return format!("cid:{v}");
        }
    }
    let nonempty = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if let Some(v) = nonempty(body.get("prompt_cache_key")) {
        return format!("pck:{v}");
    }
    for path in ["conversation_id", "session_id", "sessionId"] {
        if let Some(v) = nonempty(body.get(path)) {
            return format!("cid:{v}");
        }
    }
    if let Some(v) = body
        .get("conversation")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("cid:{v}");
    }
    let has_user = nonempty(body.get("metadata").and_then(|m| m.get("user_id"))).is_some()
        || nonempty(body.get("user")).is_some();
    if has_user {
        return session_key_of(body);
    }
    String::new()
}

pub fn session_key_of(root: &Value) -> String {
    let nonempty = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if let Some(v) = nonempty(root.get("prompt_cache_key")) {
        return format!("pck:{v}");
    }
    for path in ["conversation_id", "session_id", "sessionId"] {
        if let Some(v) = nonempty(root.get(path)) {
            return format!("cid:{v}");
        }
    }
    if let Some(v) = root
        .get("conversation")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("cid:{v}");
    }
    let user_scope = nonempty(root.get("metadata").and_then(|m| m.get("user_id")))
        .or_else(|| nonempty(root.get("user")))
        .unwrap_or_default();
    let (sys_anchor, first_user) = extract_anchor(root);
    if !first_user.is_empty() {
        let material = format!("cpa:conv:{user_scope}\0{sys_anchor}\0{first_user}");
        let digest = ring::digest::digest(&ring::digest::SHA256, material.as_bytes());
        return format!("conv:{}", hex::encode(&digest.as_ref()[..16]));
    }
    if !user_scope.is_empty() {
        return format!("uid:{user_scope}");
    }
    String::new()
}

pub fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_keys_win() {
        let mut h = HeaderMap::new();
        h.insert("x-conversation-id", " abc ".parse().unwrap());
        assert_eq!(
            session_key_of_request(&h, &json!({"prompt_cache_key":"p"})),
            "cid:abc"
        );
        assert_eq!(
            session_key_of(&json!({"prompt_cache_key":" p "})),
            "pck:p"
        );
        assert_eq!(session_key_of(&json!({"sessionId":"s"})), "cid:s");
        assert_eq!(
            session_key_of(&json!({"conversation":{"id":"c"}})),
            "cid:c"
        );
    }

    #[test]
    fn sticky_requires_explicit_or_user_scope() {
        let h = HeaderMap::new();
        assert_eq!(
            sticky_key_of_request(&h, &json!({"messages":[{"role":"user","content":"hi"}]})),
            ""
        );
        assert!(
            sticky_key_of_request(
                &h,
                &json!({"user":"u","messages":[{"role":"user","content":"hi"}]})
            )
            .starts_with("conv:")
        );
        let mut h2 = HeaderMap::new();
        h2.insert("x-conversation-id", "abc".parse().unwrap());
        assert_eq!(
            sticky_key_of_request(&h2, &json!({"messages":[]})),
            "cid:abc"
        );
    }

    #[test]
    fn anchor_hash_is_stable_and_ignores_attribution() {
        let a = json!({
            "system":[{"type":"text","text":"x-anthropic-billing-header: turn 1"},{"type":"text","text":"core"}],
            "metadata":{"user_id":"u1"},
            "messages":[{"role":"user","content":[{"type":"text","text":"hello"}]}]
        });
        let b = json!({
            "system":[{"type":"text","text":"x-anthropic-billing-header: turn 2"},{"type":"text","text":"core"}],
            "metadata":{"user_id":"u1"},
            "messages":[{"role":"user","content":"hello"}]
        });
        let ka = session_key_of(&a);
        assert!(ka.starts_with("conv:"));
        assert!(!ka.contains("core"));
        assert_eq!(session_key_of(&b), ka);
        // second user message must not affect the anchor
        let c = json!({
            "system":"core",
            "metadata":{"user_id":"u1"},
            "messages":[{"role":"system","content":"core"},{"role":"user","content":"hello"},{"role":"user","content":"later"}]
        });
        let d = json!({
            "system":"core",
            "metadata":{"user_id":"u1"},
            "messages":[{"role":"system","content":"core"},{"role":"user","content":"hello"}]
        });
        assert_eq!(session_key_of(&c), session_key_of(&d));
        let e = json!({"metadata":{"user_id":"u1"},"messages":[{"role":"user","content":"different"}]});
        assert_ne!(session_key_of(&e), session_key_of(&d));
    }

    #[test]
    fn input_and_user_scope_fallbacks() {
        let r = json!({"input":[{"role":"user","content":[{"type":"input_text","text":"question"}]}],"user":"u"});
        let k = session_key_of(&r);
        assert!(k.starts_with("conv:"));
        assert_eq!(session_key_of(&json!({"user":"u2"})), "uid:u2");
        assert_eq!(session_key_of(&json!({"messages":[]})), "");
        // rawlen fallback when content array has no text blocks
        let r2 = json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"x"}}]}]});
        assert!(session_key_of(&r2).starts_with("conv:"));
    }
}
