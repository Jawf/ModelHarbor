use super::apply_patch::{
    ApplyPatchCallState, apply_patch_failure, description as patch_description, is_apply_patch_tool,
    parameters as patch_parameters, unwrap_input,
};
use super::util::*;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const CHAT_NAME_LIMIT: usize = 64;

#[derive(Clone)]
pub struct ToolDecl {
    pub tool: Value,
    pub chat_name: String,
    pub local_name: String,
    pub namespace: String,
    pub custom: bool,
    pub shell: bool,
}

pub struct ToolIndex {
    pub declarations: Vec<ToolDecl>,
    pub by_chat: HashMap<String, ToolDecl>,
    pub by_identity: HashMap<(String, String), String>,
    pub by_raw: HashMap<String, String>,
    pub by_local: HashMap<String, String>,
    pub custom: HashSet<String>,
}

fn tool_name(tool: &Value) -> String {
    let n = trim_str(tool, "name");
    if !n.is_empty() {
        n
    } else {
        tool.get("function")
            .map(|f| trim_str(f, "name"))
            .unwrap_or_default()
    }
}
fn tool_description(tool: &Value) -> String {
    let d = str_of(tool, "description");
    if !d.is_empty() {
        d
    } else {
        tool.get("function")
            .map(|f| str_of(f, "description"))
            .unwrap_or_default()
    }
}
fn tool_parameters(tool: &Value) -> Option<Value> {
    for path in [
        &["parameters"][..],
        &["parametersJsonSchema"][..],
        &["input_schema"][..],
        &["function", "parameters"][..],
        &["function", "parametersJsonSchema"][..],
    ] {
        let mut cur = tool;
        let mut ok = true;
        for key in path {
            if let Some(v) = cur.get(*key) {
                cur = v;
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(cur.clone());
        }
    }
    None
}

fn collect_decl(tool: &Value, namespace: &str, decls: &mut Vec<ToolDecl>) {
    let typ = trim_str(tool, "type");
    let (mut custom, mut shell) = (false, false);
    match typ.as_str() {
        "" | "function" => {}
        "custom" => custom = true,
        "shell" => {
            if !namespace.is_empty()
                || tool
                    .get("environment")
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    != Some("local")
            {
                return;
            }
            shell = true;
        }
        _ => return,
    }
    let mut local = tool_name(tool);
    if shell {
        local = "__cpa_local_shell".into();
    }
    if local.is_empty() {
        return;
    }
    decls.push(ToolDecl {
        tool: tool.clone(),
        chat_name: qualify_namespace_tool_name(namespace, &local),
        local_name: local,
        namespace: namespace.to_owned(),
        custom,
        shell,
    });
}

fn scan_decls(tools: Option<&Value>, decls: &mut Vec<ToolDecl>) {
    let Some(Value::Array(arr)) = tools else {
        return;
    };
    for tool in arr {
        if trim_str(tool, "type") == "namespace" {
            if let Some(Value::Array(children)) = tool.get("tools") {
                let ns = trim_str(tool, "name");
                for child in children {
                    collect_decl(child, &ns, decls);
                }
            }
        } else {
            collect_decl(tool, "", decls);
        }
    }
}

fn walk_declarations(root: &Value) -> Vec<ToolDecl> {
    let mut decls: Vec<ToolDecl> = vec![];
    scan_decls(root.get("tools"), &mut decls);
    if let Some(Value::Array(input)) = root.get("input") {
        for item in input {
            if str_of(item, "type") == "additional_tools" {
                scan_decls(item.get("tools"), &mut decls);
            }
        }
    }
    finish_declarations(decls)
}

fn finish_declarations(mut decls: Vec<ToolDecl>) -> Vec<ToolDecl> {
    let mut reserved: HashSet<String> = HashSet::new();
    for d in &decls {
        if !d.shell {
            reserved.insert(d.local_name.clone());
            reserved.insert(d.chat_name.clone());
            reserved.insert(raw_namespace_qualified(&d.namespace, &d.local_name));
        }
    }
    let mut shell_name = "__cpa_local_shell".to_owned();
    let mut suffix = 1;
    while reserved.contains(&shell_name) {
        shell_name = format!("__cpa_local_shell_{suffix}");
        suffix += 1;
    }
    for d in &mut decls {
        if d.shell {
            d.local_name = shell_name.clone();
            d.chat_name = shell_name.clone();
        }
    }
    disambiguate_chat_tool_names(&mut decls);
    decls
}

fn raw_namespace_qualified(ns: &str, child: &str) -> String {
    let child = child.trim();
    if child.is_empty() || ns.is_empty() || child.starts_with("mcp__") {
        return child.to_owned();
    }
    if child == ns || child.starts_with(&format!("{ns}__")) {
        return child.to_owned();
    }
    if ns.ends_with("__") {
        return format!("{ns}{child}");
    }
    format!("{ns}__{child}")
}
pub fn cap_chat_tool_name(name: &str) -> String {
    if name.len() <= CHAT_NAME_LIMIT {
        return name.to_owned();
    }
    let b = name.as_bytes();
    let tail = String::from_utf8_lossy(&b[b.len() - CHAT_NAME_LIMIT..]).into_owned();
    let trimmed = tail.trim_start_matches(['_', '-']);
    if trimmed.is_empty() { tail } else { trimmed.to_owned() }
}
fn qualify_namespace_tool_name(ns: &str, child: &str) -> String {
    cap_chat_tool_name(&raw_namespace_qualified(ns, child))
}

fn disambiguate_chat_tool_names(decls: &mut [ToolDecl]) {
    let mut claimed: HashMap<String, String> = HashMap::new();
    fn claim(claimed: &mut HashMap<String, String>, candidate: &str, identity: &str) -> bool {
        match claimed.get(candidate) {
            None => {
                claimed.insert(candidate.to_owned(), identity.to_owned());
                true
            }
            Some(owner) => owner == identity,
        }
    }
    let mut long_decls = vec![];
    let mut identities = vec![String::new(); decls.len()];
    let mut local_owners: HashMap<String, String> = HashMap::new();
    let mut ambiguous_locals: HashSet<String> = HashSet::new();
    for (i, d) in decls.iter().enumerate() {
        let identity = raw_namespace_qualified(&d.namespace, &d.local_name);
        if identity.len() > CHAT_NAME_LIMIT {
            long_decls.push(i);
        } else {
            claim(&mut claimed, &identity, &identity);
        }
        identities[i] = identity.clone();
        let local = &d.local_name;
        if local.is_empty() || *local == identity || local.len() > CHAT_NAME_LIMIT {
            continue;
        }
        match local_owners.get(local) {
            None => {
                local_owners.insert(local.clone(), identity);
            }
            Some(owner) if !owner.is_empty() && *owner != identity => {
                local_owners.insert(local.clone(), String::new());
            }
            _ => {}
        }
    }
    for (local, owner) in local_owners {
        claim(&mut claimed, &local, &owner);
        if owner.is_empty() {
            ambiguous_locals.insert(local);
        }
    }
    for i in long_decls {
        let identity = &identities[i];
        let name = decls[i].chat_name.clone();
        if !ambiguous_locals.contains(&name) && claim(&mut claimed, &name, identity) {
            continue;
        }
        let mut suffix = 1;
        loop {
            let candidate = cap_chat_tool_name(&format!("{name}_{suffix}"));
            if ambiguous_locals.contains(&candidate) {
                suffix += 1;
                continue;
            }
            if claim(&mut claimed, &candidate, identity) {
                decls[i].chat_name = candidate;
                break;
            }
            suffix += 1;
        }
    }
}

impl ToolIndex {
    pub fn new(root: &Value) -> Self {
        let declarations = walk_declarations(root);
        let mut by_chat = HashMap::new();
        let mut by_identity = HashMap::new();
        let mut by_raw = HashMap::new();
        let mut by_local: HashMap<String, String> = HashMap::new();
        let mut custom = HashSet::new();
        for d in &declarations {
            by_identity
                .entry((d.namespace.clone(), d.local_name.clone()))
                .or_insert_with(|| d.chat_name.clone());
            let raw = raw_namespace_qualified(&d.namespace, &d.local_name);
            by_raw.entry(raw).or_insert_with(|| d.chat_name.clone());
            if by_chat.contains_key(&d.chat_name) {
                continue;
            }
            by_chat.insert(d.chat_name.clone(), d.clone());
            if by_local.contains_key(&d.local_name) {
                by_local.insert(d.local_name.clone(), String::new());
            } else {
                by_local.insert(d.local_name.clone(), d.chat_name.clone());
            }
            if d.custom {
                custom.insert(d.chat_name.clone());
            }
        }
        Self {
            declarations,
            by_chat,
            by_identity,
            by_raw,
            by_local,
            custom,
        }
    }
    pub fn namespace_name(&self, namespace: &str, name: &str) -> String {
        self.by_identity
            .get(&(namespace.to_owned(), name.to_owned()))
            .cloned()
            .unwrap_or_else(|| {
                self.avoid_alias(&qualify_namespace_tool_name(namespace, name))
            })
    }
    pub fn canonical_name(&self, name: &str) -> String {
        if self.by_chat.contains_key(name) {
            return name.to_owned();
        }
        if let Some(v) = self.by_raw.get(name) {
            return v.clone();
        }
        if let Some(v) = self.by_local.get(name) {
            if !v.is_empty() {
                return v.clone();
            }
        }
        self.avoid_alias(&cap_chat_tool_name(name))
    }
    pub fn avoid_alias(&self, candidate: &str) -> String {
        if !self.by_chat.contains_key(candidate) {
            return candidate.to_owned();
        }
        let mut suffix = 1;
        loop {
            let variant = cap_chat_tool_name(&format!("{candidate}_{suffix}"));
            if !self.by_chat.contains_key(&variant) {
                return variant;
            }
            suffix += 1;
        }
    }
    pub fn apply_identity(&self, item: &mut Value, qualified: &str, item_path: &str) {
        let name = qualified.trim();
        let (mut n, mut ns) = (name.to_owned(), String::new());
        if let Some(d) = self.by_chat.get(name) {
            n = d.local_name.clone();
            ns = d.namespace.clone();
        }
        let apply = |target: &mut Value| {
            if let Some(o) = target.as_object_mut() {
                o.insert("name".into(), json!(n));
                if ns.is_empty() {
                    o.remove("namespace");
                } else {
                    o.insert("namespace".into(), json!(ns));
                }
            }
        };
        if item_path.is_empty() {
            apply(item);
        } else if let Some(target) = item.get_mut(item_path) {
            apply(target);
        }
    }
    pub fn single_custom_name(&self) -> Option<(String, bool)> {
        if self.custom.len() == 1 {
            let n = self.custom.iter().next().unwrap().clone();
            return Some((n, self.by_chat.len() == 1));
        }
        None
    }
    pub fn is_shell(&self, name: &str) -> bool {
        self.by_chat.get(name).is_some_and(|d| d.shell)
    }
    pub fn shell_name(&self) -> String {
        self.declarations
            .iter()
            .find(|d| d.shell)
            .map(|d| d.chat_name.clone())
            .unwrap_or_default()
    }
    pub fn is_apply_patch(&self, name: &str) -> bool {
        self.by_chat
            .get(name)
            .is_some_and(|d| d.custom && is_apply_patch_tool(&d.tool))
    }
    pub fn chat_tools(&self) -> Vec<Value> {
        let mut seen = HashSet::new();
        let mut out = vec![];
        for d in &self.declarations {
            if !seen.insert(d.chat_name.clone()) {
                continue;
            }
            let tool = if d.custom {
                convert_custom_tool(&d.tool, &d.chat_name)
            } else if d.shell {
                convert_shell_tool(&d.chat_name)
            } else {
                convert_function_tool(&d.tool, &d.chat_name)
            };
            if let Some(t) = tool {
                out.push(t);
            }
        }
        out
    }
    pub fn shell_history(&self, items: &[Value]) -> Vec<Value> {
        let mut name = self.shell_name();
        if name.is_empty() {
            let mut reserved: HashSet<String> = HashSet::new();
            for k in self.by_chat.keys().chain(self.by_raw.keys()).chain(self.by_local.keys()) {
                reserved.insert(k.clone());
            }
            for item in items {
                let kind = str_of(item, "type");
                if kind == "function_call" || kind == "custom_tool_call" {
                    reserved.insert(self.canonical_name(&str_of(item, "name")));
                }
            }
            name = "__cpa_local_shell".into();
            let mut suffix = 1;
            while reserved.contains(&name) {
                name = format!("__cpa_local_shell_{suffix}");
                suffix += 1;
            }
        }
        items
            .iter()
            .map(|item| {
                let mut v = item.clone();
                match str_of(item, "type").as_str() {
                    "shell_call" => {
                        if let Some(env) = item.get("environment").and_then(|e| e.get("type")) {
                            if env.as_str().unwrap_or("") != "local" {
                                return v;
                            }
                        }
                        v["type"] = json!("function_call");
                        v["name"] = json!(name);
                        v["arguments"] = item.get("action").cloned().unwrap_or(Value::Null);
                    }
                    "shell_call_output" => {
                        v["type"] = json!("function_call_output");
                        v["output"] = item.clone();
                    }
                    _ => {}
                }
                v
            })
            .collect()
    }
}

fn convert_function_tool(tool: &Value, name: &str) -> Option<Value> {
    if name.trim().is_empty() {
        return None;
    }
    let mut f = Map::new();
    f.insert("name".into(), json!(name.trim()));
    let desc = tool_description(tool);
    if !desc.is_empty() {
        f.insert("description".into(), json!(desc));
    }
    f.insert(
        "parameters".into(),
        tool_parameters(tool).unwrap_or_else(|| json!({})),
    );
    Some(json!({"type":"function","function":Value::Object(f)}))
}
fn convert_custom_tool(tool: &Value, name: &str) -> Option<Value> {
    if name.trim().is_empty() {
        return None;
    }
    let mut f = Map::new();
    f.insert("name".into(), json!(name.trim()));
    let desc = tool_description(tool);
    if !desc.is_empty() {
        f.insert("description".into(), json!(desc));
    }
    let mut params = json!({"type":"object","properties":{"input":{"type":"string"}},"required":["input"]});
    if is_apply_patch_tool(tool) {
        f.insert("description".into(), json!(patch_description(tool)));
        params = patch_parameters();
    }
    f.insert("parameters".into(), params);
    Some(json!({"type":"function","function":Value::Object(f)}))
}
fn convert_shell_tool(name: &str) -> Option<Value> {
    Some(json!({
        "type":"function",
        "function":{
            "name":name,
            "description":"Request commands to execute in the client-provided local shell environment. Each commands entry is a complete shell command, not an argv element.",
            "parameters":{
                "type":"object",
                "properties":{
                    "commands":{"type":"array","items":{"type":"string"},"minItems":1},
                    "timeout_ms":{"type":"integer","minimum":1},
                    "max_output_length":{"type":"integer","minimum":1}
                },
                "required":["commands"],
                "additionalProperties":false
            }
        }
    }))
}

pub fn shell_call_placeholder(call_id: &str) -> Value {
    json!({"id":format!("sh_{call_id}"),"type":"shell_call","status":"in_progress","call_id":call_id,"action":{"commands":[]}})
}
pub fn shell_call_item(call_id: &str, arguments: &str, status: &str) -> std::result::Result<Value, String> {
    const ERR: &str = "invalid shell action: expected nonempty commands strings and optional positive integer limits";
    let action: Value = serde_json::from_str(arguments).map_err(|_| ERR.to_owned())?;
    let Some(obj) = action.as_object() else {
        return Err(ERR.into());
    };
    let commands = obj.get("commands").and_then(Value::as_array).ok_or(ERR)?;
    if commands.is_empty() {
        return Err(ERR.into());
    }
    for c in commands {
        let Some(s) = c.as_str() else {
            return Err(ERR.into());
        };
        if s.trim().is_empty() {
            return Err(ERR.into());
        }
    }
    for (k, v) in obj {
        match k.as_str() {
            "commands" => {}
            "timeout_ms" | "max_output_length" => {
                if !v.is_null() {
                    let Some(n) = v.as_f64() else {
                        return Err(ERR.into());
                    };
                    if n <= 0.0 || n.fract() != 0.0 {
                        return Err(ERR.into());
                    }
                }
            }
            _ => return Err(ERR.into()),
        }
    }
    let mut item = shell_call_placeholder(call_id);
    item["status"] = json!(status);
    item["action"] = action;
    Ok(item)
}

fn request_echo_fields(root: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    const FIELDS: [&str; 22] = [
        "instructions",
        "max_output_tokens",
        "max_tool_calls",
        "model",
        "parallel_tool_calls",
        "previous_response_id",
        "prompt_cache_key",
        "reasoning",
        "safety_identifier",
        "service_tier",
        "store",
        "temperature",
        "text",
        "tool_choice",
        "tools",
        "top_logprobs",
        "top_p",
        "truncation",
        "user",
        "metadata",
        "max_tokens",
        "",
    ];
    for key in FIELDS {
        if key.is_empty() {
            continue;
        }
        if let Some(v) = root.get(key) {
            let value = match key {
                "max_output_tokens" | "max_tokens" | "max_tool_calls" | "top_logprobs" => {
                    json!(v.as_i64().unwrap_or_else(|| v.as_f64().map(|f| f as i64).unwrap_or(0)))
                }
                "parallel_tool_calls" | "store" => json!(v.as_bool().unwrap_or(false)),
                "instructions" | "previous_response_id" | "prompt_cache_key"
                | "safety_identifier" | "service_tier" | "truncation" => {
                    json!(v.as_str().unwrap_or(""))
                }
                "temperature" | "top_p" => {
                    json!(v.as_f64().unwrap_or_else(|| v.as_i64().map(|n| n as f64).unwrap_or(0.0)))
                }
                _ => v.clone(),
            };
            out.insert(key.to_owned(), value);
        }
    }
    out
}

fn apply_echo(dst: &mut Map<String, Value>, prefix_map: Option<&str>, echo: &Map<String, Value>, skip_max_tokens: bool) {
    let target = if let Some(p) = prefix_map {
        if !dst.get(p).is_some_and(Value::is_object) {
            dst.insert(p.to_owned(), json!({}));
        }
        dst.get_mut(p).unwrap().as_object_mut().unwrap()
    } else {
        dst
    };
    for (k, v) in echo {
        if skip_max_tokens && k == "max_tokens" {
            continue;
        }
        target.insert(k.clone(), v.clone());
    }
}

fn input_file_part(item: &Value) -> Option<Value> {
    let file_id = str_of(item, "file_id");
    let file_data = str_of(item, "file_data");
    if file_id.is_empty() && file_data.is_empty() {
        return None;
    }
    let mut f = Map::new();
    if !file_id.is_empty() {
        f.insert("file_id".into(), json!(file_id));
    }
    if !file_data.is_empty() {
        f.insert("file_data".into(), json!(file_data));
    }
    let filename = str_of(item, "filename");
    if !filename.is_empty() {
        f.insert("filename".into(), json!(filename));
    }
    Some(json!({"type":"file","file":Value::Object(f)}))
}
fn input_audio_part(item: &Value) -> Option<Value> {
    let audio = item.get("input_audio");
    let mut data = audio.map(|a| str_of(a, "data")).unwrap_or_default();
    if data.is_empty() {
        data = str_of(item, "data");
    }
    if data.is_empty() {
        return None;
    }
    let mut format = audio.map(|a| str_of(a, "format")).unwrap_or_default();
    if format.is_empty() {
        format = str_of(item, "format");
    }
    let mut o = Map::new();
    o.insert("data".into(), json!(data));
    if !format.is_empty() {
        o.insert("format".into(), json!(format));
    }
    Some(json!({"type":"input_audio","input_audio":Value::Object(o)}))
}

fn chat_tool_output_image_fields(item: &Value) -> Option<(String, String)> {
    let (url_v, detail_v) = match str_of(item, "type").as_str() {
        "image_url" => (item.get("image_url").and_then(|i| i.get("url")), item.get("image_url").and_then(|i| i.get("detail"))),
        "input_image" => (item.get("image_url"), item.get("detail")),
        _ => return None,
    };
    let url = url_v?.as_str()?.trim().to_owned();
    if url.is_empty() {
        return None;
    }
    let detail = match detail_v {
        None => String::new(),
        Some(Value::String(s)) => {
            let lower = s.trim().to_ascii_lowercase();
            match lower.as_str() {
                "auto" | "low" | "high" => lower,
                "original" => "high".into(),
                _ => String::new(),
            }
        }
        Some(_) => return None,
    };
    Some((url, detail))
}
fn has_chat_tool_output_image(content: &Value) -> bool {
    let Some(arr) = content.as_array() else {
        return false;
    };
    let mut has = false;
    for item in arr {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "text" | "input_text" | "output_text" => {
                if !item.get("text").is_some_and(Value::is_string) {
                    return false;
                }
            }
            "image_url" | "input_image" => {
                if chat_tool_output_image_fields(item).is_none() {
                    return false;
                }
                has = true;
            }
            _ => {}
        }
    }
    has
}
fn chat_tool_output_part(item: &Value) -> Value {
    match str_of(item, "type").as_str() {
        "text" | "input_text" | "output_text" => json!({"type":"text","text":str_of(item,"text")}),
        "image_url" | "input_image" => {
            if let Some((url, detail)) = chat_tool_output_image_fields(item) {
                let mut img = Map::new();
                img.insert("url".into(), json!(url));
                if !detail.is_empty() {
                    img.insert("detail".into(), json!(detail));
                }
                return json!({"type":"image_url","image_url":Value::Object(img)});
            }
            json!({"type":"text","text":item.to_string()})
        }
        _ => json!({"type":"text","text":if item.is_string() { item.as_str().unwrap_or("").to_owned() } else { item.to_string() }}),
    }
}
fn set_function_output_content(msg: &mut Value, output: &Value) {
    let mut structured = output.clone();
    if let Some(s) = output.as_str() {
        if let Ok(parsed) = serde_json::from_str::<Value>(s) {
            structured = parsed;
        } else {
            msg["content"] = json!(s);
            return;
        }
    }
    if has_chat_tool_output_image(&structured) {
        let parts: Vec<Value> = structured
            .as_array()
            .unwrap()
            .iter()
            .map(chat_tool_output_part)
            .collect();
        msg["content"] = Value::Array(parts);
        return;
    }
    msg["content"] = json!(match output {
        Value::String(s) => s.clone(),
        other => responses_tool_output_text(other),
    });
}
fn set_custom_output_content(msg: &mut Value, output: &Value) {
    let mut structured = output.clone();
    if let Some(s) = output.as_str() {
        if let Ok(parsed) = serde_json::from_str::<Value>(s) {
            structured = parsed;
        }
    }
    if has_chat_tool_output_image(&structured) {
        set_function_output_content(msg, output);
        return;
    }
    msg["content"] = json!(responses_tool_output_text(output));
}
fn append_standalone_output(
    messages: &mut Vec<Value>,
    output: Option<&Value>,
    custom: bool,
) {
    let mut msg = json!({"role":"user","content":""});
    if let Some(out) = output {
        if custom {
            set_custom_output_content(&mut msg, out);
        } else {
            set_function_output_content(&mut msg, out);
        }
    }
    let Some(content) = msg.get("content") else {
        return;
    };
    if let Some(s) = content.as_str() {
        if s.trim().is_empty() {
            return;
        }
    } else if let Some(a) = content.as_array() {
        if a.is_empty() {
            return;
        }
    }
    messages.push(msg);
}

fn collect_responses_reasoning(item: &Value) -> String {
    let mut out = String::new();
    if let Some(arr) = item.get("summary").and_then(Value::as_array) {
        for s in arr {
            if str_of(s, "type") == "summary_text" {
                out.push_str(&str_of(s, "text"));
            }
        }
    }
    if out.is_empty() {
        "[reasoning unavailable]".into()
    } else {
        out
    }
}
fn is_usable_reasoning(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t != "[reasoning unavailable]"
}

#[allow(dead_code)]
fn function_call_value_from_tool(tool_call: &Value) -> Value {
    // already constructed object: append clone
    tool_call.clone()
}

pub fn responses_request(model: &str, root: &Value, stream: bool) -> std::result::Result<Value, String> {
    let tool_index = ToolIndex::new(root);
    let mut e = UserDrops::default();
    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("messages".into(), json!([]));
    out.insert("stream".into(), json!(stream));

    if let Some(fmt) = root.get("text").and_then(|t| t.get("format")) {
        match str_of(fmt, "type").as_str() {
            "text" | "json_object" => {
                out.insert("response_format".into(), json!({"type":str_of(fmt,"type")}));
            }
            "json_schema" => {
                let mut js = Map::new();
                for k in ["name", "description", "strict"] {
                    if let Some(v) = fmt.get(k) {
                        js.insert(k.into(), v.clone());
                    }
                }
                if let Some(s) = fmt.get("schema") {
                    js.insert("schema".into(), s.clone());
                }
                out.insert(
                    "response_format".into(),
                    json!({"type":"json_schema","json_schema":Value::Object(js)}),
                );
            }
            _ => {}
        }
    }
    if let Some(mt) = root.get("max_output_tokens") {
        out.insert("max_tokens".into(), mt.clone());
    }

    let mut messages: Vec<Value> = vec![];
    if let Some(inst) = root.get("instructions") {
        messages.push(json!({"role":"system","content":inst.as_str().unwrap_or("")}));
    }

    let mut duplicate_output_ids: HashSet<String> = HashSet::new();
    match root.get("input") {
        Some(Value::Array(input_arr)) => {
            let raw_items = tool_index.shell_history(input_arr);
            let mut explicit_counts: HashMap<String, i64> = HashMap::new();
            let mut missing_count = 0usize;
            for item in &raw_items {
                let kind = str_of(item, "type");
                if kind == "function_call_output" || kind == "custom_tool_call_output" {
                    let id = extract_responses_call_id(item);
                    if id.is_empty() {
                        missing_count += 1;
                    } else {
                        *explicit_counts.entry(id).or_default() += 1;
                    }
                }
            }
            let mut unclaimed: HashSet<String> = HashSet::new();
            for item in &raw_items {
                let kind = str_of(item, "type");
                if kind == "function_call" || kind == "custom_tool_call" {
                    let id = extract_responses_call_id(item);
                    if !id.is_empty() && explicit_counts.get(&id).copied().unwrap_or(0) == 0 {
                        unclaimed.insert(id);
                    }
                }
            }
            let mut input_items = raw_items.clone();
            normalize_responses_tool_call_outputs(&mut input_items);
            if missing_count > 1 || (missing_count > 0 && unclaimed.len() > 1) {
                for (idx, item) in input_items.iter_mut().enumerate() {
                    let kind = str_of(item, "type");
                    if (kind == "function_call_output" || kind == "custom_tool_call_output")
                        && idx < raw_items.len()
                        && extract_responses_call_id(&raw_items[idx]).is_empty()
                    {
                        if let Some(o) = item.as_object_mut() {
                            o.remove("call_id");
                            o.remove("tool_call_id");
                            o.remove("callId");
                        }
                    }
                }
            }

            let mut has_reasoning = false;
            let non_reasoning_empty = |s: &str| {
                let s = s.trim().to_ascii_lowercase();
                !(s.is_empty() || matches!(s.as_str(), "none" | "0" | "false" | "{}"))
            };
            if let Some(eff) = root.get("reasoning").and_then(|r| r.get("effort")) {
                has_reasoning = non_reasoning_empty(eff.as_str().unwrap_or(""));
            } else if let Some(eff) = root.get("reasoning_effort") {
                has_reasoning = non_reasoning_empty(eff.as_str().unwrap_or(""));
            } else if let Some(r) = root.get("reasoning") {
                has_reasoning = non_reasoning_empty(&r.to_string());
            }
            if !has_reasoning {
                for item in &raw_items {
                    if str_of(item, "type") == "reasoning" || item.get("reasoning_content").is_some() {
                        has_reasoning = true;
                        break;
                    }
                }
            }

            let mut pending_tool_calls: Vec<Value> = vec![];
            let mut pending_tool_call_ids: Vec<String> = vec![];
            let mut pending_reasoning = String::new();
            let mut latest_reasoning = String::new();
            let mut awaiting_tool_outputs: HashSet<String> = HashSet::new();
            let mut output_counts: HashMap<String, i64> = HashMap::new();
            let mut mergeable_assistant_index: Option<usize> = None;

            let fallback_reasoning = |latest: &String| -> String {
                if !latest.is_empty() {
                    latest.clone()
                } else if has_reasoning {
                    "[reasoning unavailable]".into()
                } else {
                    String::new()
                }
            };
            let flush_pending_tool_calls = |pending_calls: &mut Vec<Value>,
                                               pending_ids: &mut Vec<String>,
                                               pending_reasoning: &mut String,
                                               latest_reasoning: &mut String,
                                               awaiting: &mut HashSet<String>,
                                               messages: &mut Vec<Value>,
                                               mergeable: &mut Option<usize>| {
                if pending_calls.is_empty() {
                    return;
                }
                let reasoning = std::mem::take(pending_reasoning);
                let mut merged = false;
                if let Some(mi) = *mergeable {
                    if mi == messages.len().saturating_sub(1) {
                        let is_assistant = str_of(&messages[mi], "role") == "assistant";
                        let no_tools = messages[mi].get("tool_calls").is_none();
                        if is_assistant && no_tools {
                            let mut updated = messages[mi].clone();
                            updated["tool_calls"] = Value::Array(pending_calls.clone());
                            let combined = combine_reasoning(
                                &str_of(&messages[mi], "reasoning_content"),
                                &reasoning,
                            );
                            if !combined.is_empty() {
                                updated["reasoning_content"] = json!(combined);
                                if is_usable_reasoning(&combined) {
                                    *latest_reasoning = combined;
                                }
                            } else {
                                let fb = fallback_reasoning(latest_reasoning);
                                if !fb.is_empty() {
                                    updated["reasoning_content"] = json!(fb);
                                }
                            }
                            messages[mi] = updated;
                            merged = true;
                        }
                    }
                }
                if !merged {
                    let mut msg = json!({"role":"assistant","tool_calls":pending_calls.clone()});
                    if !reasoning.is_empty() {
                        msg["reasoning_content"] = json!(reasoning);
                        if is_usable_reasoning(&reasoning) {
                            *latest_reasoning = reasoning;
                        }
                    } else {
                        let fb = fallback_reasoning(latest_reasoning);
                        if !fb.is_empty() {
                            msg["reasoning_content"] = json!(fb);
                        }
                    }
                    messages.push(msg);
                }
                for id in pending_ids.iter() {
                    let t = id.trim();
                    if !t.is_empty() {
                        awaiting.insert(t.to_owned());
                    }
                }
                pending_calls.clear();
                pending_ids.clear();
                *mergeable = None;
            };
            let append_pending_reasoning = |pending: &mut String,
                                                latest: &mut String,
                                                messages: &mut Vec<Value>| {
                let rc = std::mem::take(pending);
                if rc.is_empty() {
                    return;
                }
                if is_usable_reasoning(&rc) {
                    *latest = rc.clone();
                }
                messages.push(json!({"role":"assistant","content":"","reasoning_content":rc}));
            };

            for item in &input_items {
                let mut item_type = str_of(item, "type");
                if item_type.is_empty() && !str_of(item, "role").is_empty() {
                    item_type = "message".into();
                }
                if item_type != "function_call" && item_type != "custom_tool_call" {
                    flush_pending_tool_calls(
                        &mut pending_tool_calls,
                        &mut pending_tool_call_ids,
                        &mut pending_reasoning,
                        &mut latest_reasoning,
                        &mut awaiting_tool_outputs,
                        &mut messages,
                        &mut mergeable_assistant_index,
                    );
                }
                match item_type.as_str() {
                    "message" | "" => {
                        let mut role = str_of(item, "role");
                        let is_user_turn = role == "user";
                        if role == "developer" {
                            role = "user".into();
                        }
                        mergeable_assistant_index = None;
                        if role != "assistant" {
                            append_pending_reasoning(
                                &mut pending_reasoning,
                                &mut latest_reasoning,
                                &mut messages,
                            );
                            latest_reasoning.clear();
                        }
                        let mut msg = json!({"role":role,"content":[]});
                        let content = item.get("content");
                        if let Some(Value::Array(content_arr)) = content {
                            let mut parts: Vec<Value> = vec![];
                            let mut turn_sendable = 0usize;
                            for part_item in content_arr {
                                let mut ct = str_of(part_item, "type");
                                if ct.is_empty() {
                                    ct = "input_text".into();
                                }
                                match ct.as_str() {
                                    "input_text" | "output_text" => {
                                        let text = str_of(part_item, "text");
                                        parts.push(json!({"type":"text","text":text}));
                                        if !text.is_empty() {
                                            turn_sendable += 1;
                                        }
                                    }
                                    "input_video" | "video_url" => {
                                        let mut vu = Map::new();
                                        match part_item.get("video_url") {
                                            Some(Value::Object(o)) => {
                                                for (k, v) in o {
                                                    vu.insert(k.clone(), v.clone());
                                                }
                                            }
                                            Some(other) if !other.is_null() => {
                                                vu.insert("url".into(), other.clone());
                                            }
                                            _ => {}
                                        }
                                        if let Some(p) = part_item.get("processing") {
                                            vu.insert("processing".into(), p.clone());
                                        }
                                        parts.push(json!({"type":"video_url","video_url":Value::Object(vu)}));
                                        turn_sendable += 1;
                                    }
                                    "input_image" => {
                                        let url = str_of(part_item, "image_url");
                                        let mut img = Map::new();
                                        img.insert("url".into(), json!(url));
                                        if let Some(d) = part_item.get("detail") {
                                            if let Some(s) = d.as_str() {
                                                let norm = s.trim().to_ascii_lowercase();
                                                match norm.as_str() {
                                                    "auto" | "low" | "high" => {
                                                        img.insert("detail".into(), json!(norm));
                                                    }
                                                    "original" => {
                                                        img.insert("detail".into(), json!("high"));
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        parts.push(json!({"type":"image_url","image_url":Value::Object(img)}));
                                        turn_sendable += 1;
                                    }
                                    "input_file" => {
                                        if let Some(p) = input_file_part(part_item) {
                                            parts.push(p);
                                            turn_sendable += 1;
                                        } else if is_user_turn {
                                            e.drop_part("input_file");
                                        }
                                    }
                                    "input_audio" => {
                                        if let Some(p) = input_audio_part(part_item) {
                                            parts.push(p);
                                            turn_sendable += 1;
                                        } else if is_user_turn {
                                            e.drop_part("input_audio");
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            if is_user_turn {
                                e.end_turn(turn_sendable);
                            }
                            if !parts.is_empty() {
                                msg["content"] = Value::Array(parts);
                            }
                        } else if let Some(Value::String(s)) = content {
                            msg["content"] = json!(s);
                        }
                        if role == "assistant" {
                            let rc = combine_reasoning(
                                &std::mem::take(&mut pending_reasoning),
                                &str_of(item, "reasoning_content"),
                            );
                            if !rc.is_empty() {
                                msg["reasoning_content"] = json!(rc);
                                if is_usable_reasoning(&rc) {
                                    latest_reasoning = rc;
                                }
                            }
                        }
                        messages.push(msg);
                        if role == "assistant" {
                            mergeable_assistant_index = Some(messages.len() - 1);
                        }
                    }
                    "reasoning" => {
                        let rc = collect_responses_reasoning(item);
                        pending_reasoning = combine_reasoning(&pending_reasoning, &rc);
                        if is_usable_reasoning(&rc) {
                            latest_reasoning = rc;
                        }
                    }
                    "function_call" => {
                        let rc = str_of(item, "reasoning_content");
                        pending_reasoning = combine_reasoning(&pending_reasoning, &rc);
                        if is_usable_reasoning(&rc) {
                            latest_reasoning = rc;
                        }
                        let mut call = json!({"id":"","type":"function","function":{"name":"","arguments":""}});
                        let cid = extract_responses_call_id(item);
                        if !cid.is_empty() {
                            call["id"] = json!(cid);
                        }
                        if let Some(name) = item.get("name") {
                            let raw_name = match name {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            };
                            let ns = trim_str(item, "namespace");
                            let fname = if !ns.is_empty() {
                                tool_index.namespace_name(&ns, &raw_name)
                            } else {
                                tool_index.canonical_name(&raw_name)
                            };
                            call["function"]["name"] = json!(fname);
                        }
                        if let Some(args) = item.get("arguments") {
                            call["function"]["arguments"] = json!(match args {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            });
                        }
                        pending_tool_calls.push(call);
                        if !cid.is_empty() {
                            pending_tool_call_ids.push(cid);
                        }
                    }
                    "function_call_output" => {
                        mergeable_assistant_index = None;
                        let cid = extract_responses_call_id(item);
                        if !cid.is_empty() {
                            let c = output_counts.entry(cid.clone()).or_default();
                            *c += 1;
                            if *c > 1 {
                                duplicate_output_ids.insert(cid.clone());
                            }
                        }
                        if !awaiting_tool_outputs.contains(&cid) {
                            append_standalone_output(&mut messages, item.get("output"), false);
                        } else {
                            awaiting_tool_outputs.remove(&cid);
                            let mut msg = json!({"role":"tool","tool_call_id":cid,"content":""});
                            if let Some(out) = item.get("output") {
                                set_function_output_content(&mut msg, out);
                            }
                            messages.push(msg);
                        }
                    }
                    "custom_tool_call" => {
                        let rc = str_of(item, "reasoning_content");
                        pending_reasoning = combine_reasoning(&pending_reasoning, &rc);
                        if is_usable_reasoning(&rc) {
                            latest_reasoning = rc;
                        }
                        let cid = extract_responses_call_id(item);
                        let raw_name = str_of(item, "name");
                        let ns = str_of(item, "namespace");
                        let fname = if !ns.is_empty() {
                            tool_index.namespace_name(&ns, &raw_name)
                        } else {
                            tool_index.canonical_name(&raw_name)
                        };
                        let wrapped = json!({"input": str_of(item, "input")}).to_string();
                        let call = json!({
                            "id":cid,
                            "type":"function",
                            "function":{"name":fname,"arguments":wrapped}
                        });
                        pending_tool_calls.push(call);
                        if !cid.is_empty() {
                            pending_tool_call_ids.push(cid);
                        }
                    }
                    "custom_tool_call_output" => {
                        mergeable_assistant_index = None;
                        let cid = extract_responses_call_id(item);
                        if !cid.is_empty() {
                            let c = output_counts.entry(cid.clone()).or_default();
                            *c += 1;
                            if *c > 1 {
                                duplicate_output_ids.insert(cid.clone());
                            }
                        }
                        if !awaiting_tool_outputs.contains(&cid) {
                            append_standalone_output(&mut messages, item.get("output"), true);
                        } else {
                            awaiting_tool_outputs.remove(&cid);
                            let mut msg = json!({"role":"tool","tool_call_id":cid,"content":""});
                            if let Some(out) = item.get("output") {
                                set_custom_output_content(&mut msg, out);
                            }
                            messages.push(msg);
                        }
                    }
                    _ => {
                        mergeable_assistant_index = None;
                    }
                }
            }
            flush_pending_tool_calls(
                &mut pending_tool_calls,
                &mut pending_tool_call_ids,
                &mut pending_reasoning,
                &mut latest_reasoning,
                &mut awaiting_tool_outputs,
                &mut messages,
                &mut mergeable_assistant_index,
            );
            append_pending_reasoning(
                &mut pending_reasoning,
                &mut latest_reasoning,
                &mut messages,
            );
        }
        Some(Value::String(s)) => {
            messages.push(json!({"role":"user","content":s}));
        }
        _ => {}
    }
    if !messages.is_empty() {
        let extra: Vec<String> = duplicate_output_ids.into_iter().collect();
        align_openai_tool_call_messages(&mut messages, &extra);
        out.insert("messages".into(), Value::Array(messages));
    }

    let chat_tools = tool_index.chat_tools();
    if !chat_tools.is_empty() {
        out.insert("tools".into(), Value::Array(chat_tools));
        if let Some(p) = root.get("parallel_tool_calls") {
            out.insert("parallel_tool_calls".into(), json!(p.as_bool().unwrap_or(false)));
        }
        if let Some(tc) = root.get("tool_choice") {
            let converted = convert_tool_choice(tc, &tool_index);
            out.insert("tool_choice".into(), converted);
        }
    }
    if let Some(eff) = root.get("reasoning").and_then(|r| r.get("effort")) {
        let effort = eff.as_str().unwrap_or("").trim().to_ascii_lowercase();
        if !effort.is_empty() {
            out.insert("reasoning_effort".into(), json!(effort));
        }
    }
    if let Some(u) = root.get("user").and_then(Value::as_str) {
        let u = u.trim();
        if !u.is_empty() {
            out.insert("user".into(), json!(u));
        }
    }
    e.finish()?;
    Ok(Value::Object(out))
}

fn convert_tool_choice(tc: &Value, idx: &ToolIndex) -> Value {
    let Some(obj) = tc.as_object() else {
        return tc.clone();
    };
    let typ = str_of(tc, "type");
    if typ == "shell" {
        let name = idx.shell_name();
        if !name.is_empty() {
            return json!({"type":"function","function":{"name":name}});
        }
    }
    if typ != "function" && typ != "custom" {
        return tc.clone();
    }
    let mut name = tc
        .get("function")
        .map(|f| str_of(f, "name"))
        .unwrap_or_default();
    if name.is_empty() {
        name = tc
            .get("custom")
            .map(|f| str_of(f, "name"))
            .unwrap_or_default();
    }
    if name.is_empty() {
        name = str_of(tc, "name");
    }
    if name.is_empty() {
        return tc.clone();
    }
    let mut ns = trim_str(tc, "namespace");
    if ns.is_empty() {
        ns = tc
            .get("function")
            .map(|f| trim_str(f, "namespace"))
            .unwrap_or_default();
    }
    if ns.is_empty() {
        ns = tc
            .get("custom")
            .map(|f| trim_str(f, "namespace"))
            .unwrap_or_default();
    }
    let final_name = if !ns.is_empty() {
        idx.namespace_name(&ns, &name)
    } else {
        idx.canonical_name(&name)
    };
    let _ = obj;
    json!({"type":"function","function":{"name":final_name}})
}

#[derive(Default)]
struct UserDrops {
    turn: String,
    first: String,
}
impl UserDrops {
    fn drop_part(&mut self, t: &str) {
        if self.turn.is_empty() {
            self.turn = t.to_owned();
        }
    }
    fn end_turn(&mut self, sendable: usize) {
        if !self.turn.is_empty() && sendable == 0 && self.first.is_empty() {
            self.first = std::mem::take(&mut self.turn);
        }
        self.turn.clear();
    }
    fn finish(&self) -> std::result::Result<(), String> {
        if self.first.is_empty() {
            Ok(())
        } else {
            Err(format!("unsupported content part: {}", self.first))
        }
    }
}

fn frame(event: &str, mut payload: Value) -> String {
    if let Some(o) = payload.as_object_mut() {
        o.insert("type".into(), json!(event));
    }
    format!("event: {event}\ndata: {payload}\n\n")
}

#[derive(Clone)]
struct ReasoningData {
    id: String,
    text: String,
    output_index: usize,
}

pub struct ResponsesStream {
    model: String,
    #[allow(dead_code)]
    original: Value,
    tool_index: ToolIndex,
    echo: Map<String, Value>,
    seq: u64,
    response_id: String,
    created: i64,
    started: bool,
    completed_emitted: bool,
    completion_pending: bool,
    reasoning_id: String,
    reasoning_index: usize,
    reasoning_buf: String,
    reasonings: Vec<ReasoningData>,
    msg_text_buf: HashMap<i64, String>,
    msg_output_ix: HashMap<i64, usize>,
    msg_item_added: HashMap<i64, bool>,
    msg_content_added: HashMap<i64, bool>,
    msg_item_done: HashMap<i64, bool>,
    func_args_buf: HashMap<String, String>,
    func_names: HashMap<String, String>,
    func_call_ids: HashMap<String, String>,
    func_identity_conflicts: HashMap<String, bool>,
    func_output_ix: HashMap<String, usize>,
    func_args_sent: HashMap<String, usize>,
    func_item_added: HashMap<String, bool>,
    func_item_custom: HashMap<String, bool>,
    func_args_done: HashMap<String, bool>,
    func_item_done: HashMap<String, bool>,
    apply_patch_calls: HashMap<String, ApplyPatchCallState>,
    custom_tool_names: HashSet<String>,
    finish_reason: String,
    next_output_ix: usize,
    prompt_tokens: i64,
    cached_tokens: i64,
    completion_tokens: i64,
    total_tokens: i64,
    reasoning_tokens: i64,
    usage_seen: bool,
    tool_input_error: Option<String>,
}

impl ResponsesStream {
    pub fn new(model: &str, original: &Value, translated: &Value) -> Self {
        let request = if original.is_object() { original } else { translated };
        let tool_index = ToolIndex::new(request);
        let echo = request_echo_fields(request);
        Self {
            model: {
                let n = request_model_name(original, translated);
                if n.is_empty() { model.to_owned() } else { n }
            },
            original: request.clone(),
            tool_index,
            echo,
            seq: 0,
            response_id: String::new(),
            created: 0,
            started: false,
            completed_emitted: false,
            completion_pending: false,
            reasoning_id: String::new(),
            reasoning_index: 0,
            reasoning_buf: String::new(),
            reasonings: vec![],
            msg_text_buf: HashMap::new(),
            msg_output_ix: HashMap::new(),
            msg_item_added: HashMap::new(),
            msg_content_added: HashMap::new(),
            msg_item_done: HashMap::new(),
            func_args_buf: HashMap::new(),
            func_names: HashMap::new(),
            func_call_ids: HashMap::new(),
            func_identity_conflicts: HashMap::new(),
            func_output_ix: HashMap::new(),
            func_args_sent: HashMap::new(),
            func_item_added: HashMap::new(),
            func_item_custom: HashMap::new(),
            func_args_done: HashMap::new(),
            func_item_done: HashMap::new(),
            apply_patch_calls: HashMap::new(),
            custom_tool_names: HashSet::new(),
            finish_reason: String::new(),
            next_output_ix: 0,
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reasoning_tokens: 0,
            usage_seen: false,
            tool_input_error: None,
        }
    }
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
    fn alloc_output(&mut self) -> usize {
        let ix = self.next_output_ix;
        self.next_output_ix += 1;
        ix
    }
    fn is_incomplete(&self) -> bool {
        matches!(self.finish_reason.as_str(), "length" | "max_tokens" | "content_filter")
    }
    fn incomplete_details(&self) -> Option<Value> {
        match self.finish_reason.as_str() {
            "length" | "max_tokens" => Some(json!({"reason":"max_output_tokens"})),
            "content_filter" => Some(json!({"reason":"content_filter"})),
            _ => None,
        }
    }
    fn fail_tool_input(&mut self, err: &str, out: &mut Vec<String>) {
        if self.tool_input_error.is_none() {
            self.tool_input_error = Some(err.to_owned());
            let seq = self.next_seq();
            let mut failure = apply_patch_failure(&self.response_id, seq);
            if err.starts_with("invalid shell action") {
                failure["response"]["error"]["message"] = json!(err);
            }
            out.push(frame("response.failed", failure));
        }
    }
    fn stop_reasoning(&mut self, out: &mut Vec<String>) {
        if self.reasoning_id.is_empty() {
            return;
        }
        let id = self.reasoning_id.clone();
        let index = self.reasoning_index;
        let text = self.reasoning_buf.clone();
        let seq = self.next_seq();
        out.push(frame(
            "response.reasoning_summary_text.done",
            json!({"type":"response.reasoning_summary_text.done","sequence_number":seq,"item_id":id,"output_index":index,"summary_index":0,"text":text}),
        ));
        let seq = self.next_seq();
        out.push(frame(
            "response.reasoning_summary_part.done",
            json!({"type":"response.reasoning_summary_part.done","sequence_number":seq,"item_id":id,"output_index":index,"summary_index":0,"part":{"type":"summary_text","text":text}}),
        ));
        let seq = self.next_seq();
        out.push(frame(
            "response.output_item.done",
            json!({"type":"response.output_item.done","sequence_number":seq,"item":{"id":id,"type":"reasoning","encrypted_content":"","summary":[{"type":"summary_text","text":text}]},"output_index":index}),
        ));
        self.reasonings.push(ReasoningData {
            id,
            text,
            output_index: index,
        });
        self.reasoning_id.clear();
    }
    fn emit_message_item_done(&mut self, idx: i64, out: &mut Vec<String>) {
        if !self.msg_item_added.get(&idx).copied().unwrap_or(false)
            || self.msg_item_done.get(&idx).copied().unwrap_or(false)
        {
            return;
        }
        let output_index = self.msg_output_ix.get(&idx).copied().unwrap_or(0);
        let full = self.msg_text_buf.get(&idx).cloned().unwrap_or_default();
        let msg_id = format!("msg_{}_{}", self.response_id, idx);
        let seq = self.next_seq();
        out.push(frame(
            "response.output_text.done",
            json!({"type":"response.output_text.done","sequence_number":seq,"item_id":msg_id,"output_index":output_index,"content_index":0,"text":full,"logprobs":[]}),
        ));
        let seq = self.next_seq();
        out.push(frame(
            "response.content_part.done",
            json!({"type":"response.content_part.done","sequence_number":seq,"item_id":msg_id,"output_index":output_index,"content_index":0,"part":{"type":"output_text","annotations":[],"logprobs":[],"text":full}}),
        ));
        let status = if self.is_incomplete() { "incomplete" } else { "completed" };
        let seq = self.next_seq();
        out.push(frame(
            "response.output_item.done",
            json!({"type":"response.output_item.done","sequence_number":seq,"output_index":output_index,"item":{"id":msg_id,"type":"message","status":status,"content":[{"type":"output_text","annotations":[],"logprobs":[],"text":full}],"role":"assistant"}}),
        ));
        self.msg_item_done.insert(idx, true);
    }
    fn emit_tool_item(&mut self, key: &str, force: bool, out: &mut Vec<String>) {
        if self.func_item_added.get(key).copied().unwrap_or(false) {
            return;
        }
        let mut call_id = self.func_call_ids.get(key).cloned().unwrap_or_default();
        let raw_name = self.func_names.get(key).cloned().unwrap_or_default();
        let name = self.tool_index.canonical_name(&raw_name);
        self.func_names.insert(key.to_owned(), name.clone());
        if !force && (call_id.is_empty() || name.is_empty()) {
            return;
        }
        let mut name = name;
        if name.is_empty() {
            if let Some((custom, _)) = self.tool_index.single_custom_name() {
                name = custom.clone();
                self.func_names.insert(key.to_owned(), custom);
            }
        }
        if self.tool_index.is_apply_patch(&name)
            && self.func_identity_conflicts.get(key).copied().unwrap_or(false)
        {
            self.fail_tool_input("conflicting apply_patch call identity", out);
            return;
        }
        if call_id.is_empty() {
            call_id = format!("call_{}_{}", self.response_id, key.replace(':', "_"));
            self.func_call_ids.insert(key.to_owned(), call_id.clone());
        }
        let output_index = *self.func_output_ix.get(key).unwrap_or(&0);
        let is_custom = self.custom_tool_names.contains(&name);
        self.func_item_custom.insert(key.to_owned(), is_custom);
        if self.tool_index.is_shell(&name) {
            let seq = self.next_seq();
            out.push(frame(
                "response.output_item.added",
                json!({"type":"response.output_item.added","sequence_number":seq,"output_index":output_index,"item":shell_call_placeholder(&call_id)}),
            ));
        } else if is_custom {
            if self.tool_index.is_apply_patch(&name) {
                let d = self.tool_index.by_chat.get(&name).unwrap().clone();
                self.apply_patch_calls.insert(
                    key.to_owned(),
                    ApplyPatchCallState {
                        item_id: format!("ctc_{call_id}"),
                        call_id: call_id.clone(),
                        name: d.local_name,
                        namespace: d.namespace,
                        output_index,
                        decoder: Default::default(),
                    },
                );
            }
            let seq = self.next_seq();
            let mut item = json!({"id":format!("ctc_{call_id}"),"type":"custom_tool_call","status":"in_progress","input":"","call_id":call_id,"name":""});
            let mut ev = json!({"type":"response.output_item.added","sequence_number":seq,"output_index":output_index,"item":Value::Null});
            self.tool_index.apply_identity(&mut item, &name, "");
            ev["item"] = item;
            out.push(frame("response.output_item.added", ev));
        } else {
            let seq = self.next_seq();
            let mut item = json!({"id":format!("fc_{call_id}"),"type":"function_call","status":"in_progress","arguments":"","call_id":call_id,"name":""});
            self.tool_index.apply_identity(&mut item, &name, "");
            out.push(frame(
                "response.output_item.added",
                json!({"type":"response.output_item.added","sequence_number":seq,"output_index":output_index,"item":item}),
            ));
        }
        self.func_item_added.insert(key.to_owned(), true);
    }
    fn emit_pending_function_args(&mut self, key: &str, out: &mut Vec<String>) {
        if !self.func_item_added.get(key).copied().unwrap_or(false)
            || self.tool_input_error.is_some()
            || self
                .tool_index
                .is_shell(self.func_names.get(key).map(String::as_str).unwrap_or(""))
        {
            return;
        }
        let Some(args) = self.func_args_buf.get(key).cloned() else {
            return;
        };
        let sent = self.func_args_sent.get(key).copied().unwrap_or(0);
        if args.len() <= sent {
            return;
        }
        let delta = args[sent..].to_owned();
        if self.func_item_custom.get(key).copied().unwrap_or(false) {
            let mut patch_event: Option<(String, String, usize, String)> = None;
            let mut fail_error: Option<String> = None;
            if let Some(patch) = self.apply_patch_calls.get_mut(key) {
                match patch.push_arguments(&delta) {
                    Ok(patch_delta) => {
                        if !patch_delta.is_empty() {
                            self.seq += 1;
                            patch_event = Some((
                                patch.item_id.clone(),
                                patch.call_id.clone(),
                                patch.output_index,
                                patch_delta,
                            ));
                        }
                    }
                    Err(e) => fail_error = Some(e),
                }
                self.func_args_sent.insert(key.to_owned(), args.len());
            }
            if let Some((item_id, call_id, output_index, patch_delta)) = patch_event {
                out.push(frame(
                    "response.custom_tool_call_input.delta",
                    json!({"type":"response.custom_tool_call_input.delta","item_id":item_id,"call_id":call_id,"output_index":output_index,"sequence_number":self.seq,"delta":patch_delta}),
                ));
            }
            if let Some(e) = fail_error {
                self.fail_tool_input(&e, out);
            }
            return;
        }
        let call_id = self.func_call_ids.get(key).cloned().unwrap_or_default();
        let output_index = *self.func_output_ix.get(key).unwrap_or(&0);
        let seq = self.next_seq();
        out.push(frame(
            "response.function_call_arguments.delta",
            json!({"type":"response.function_call_arguments.delta","sequence_number":seq,"item_id":format!("fc_{call_id}"),"output_index":output_index,"delta":delta}),
        ));
        self.func_args_sent.insert(key.to_owned(), args.len());
    }
    fn finalize_open_items(&mut self, out: &mut Vec<String>) {
        if self.tool_input_error.is_some() {
            return;
        }
        let mut msg_idxs: Vec<i64> = self.msg_item_added.keys().copied().collect();
        msg_idxs.sort_by_key(|i| self.msg_output_ix.get(i).copied().unwrap_or(0));
        for i in msg_idxs {
            self.emit_message_item_done(i, out);
        }
        if !self.reasoning_id.is_empty() {
            let text = self.reasoning_buf.clone();
            self.stop_reasoning(out);
            self.reasoning_buf.clear();
            let _ = text;
        }
        if self.func_args_buf.is_empty() {
            return;
        }
        let mut keys: Vec<String> = self.func_args_buf.keys().cloned().collect();
        keys.sort_by(|a, b| {
            let la = self.func_output_ix.get(a).copied().unwrap_or(0);
            let lb = self.func_output_ix.get(b).copied().unwrap_or(0);
            la.cmp(&lb).then(a.cmp(b))
        });
        for key in keys {
            if self.func_item_done.get(&key).copied().unwrap_or(false) {
                continue;
            }
            let buf = self.func_args_buf.get(&key).cloned().unwrap_or_default();
            let has_args = !buf.is_empty();
            let is_incomplete = self.is_incomplete();
            let explicit_tool_finish =
                self.finish_reason == "tool_calls" || self.finish_reason == "stop";
            let mut name = self.tool_index.canonical_name(
                self.func_names.get(&key).map(String::as_str).unwrap_or(""),
            );
            if name.is_empty() {
                if let Some((n, _)) = self.tool_index.single_custom_name() {
                    name = n;
                }
            }
            if !self.tool_index.is_apply_patch(&name)
                && self.finish_reason.is_empty()
                && (!has_args || serde_json::from_str::<Value>(&buf).is_err())
            {
                continue;
            }
            self.emit_tool_item(&key, true, out);
            self.emit_pending_function_args(&key, out);
            if self.tool_input_error.is_some() {
                return;
            }
            let call_id = self.func_call_ids.get(&key).cloned().unwrap_or_default();
            if call_id.is_empty() || self.func_item_done.get(&key).copied().unwrap_or(false) {
                continue;
            }
            let output_index = *self.func_output_ix.get(&key).unwrap_or(&0);
            let tool_status = if is_incomplete { "incomplete" } else { "completed" };
            let args = if has_args {
                buf.clone()
            } else if is_incomplete || !explicit_tool_finish {
                String::new()
            } else {
                "{}".to_owned()
            };
            if self.tool_index.is_shell(&name) {
                match shell_call_item(&call_id, &args, tool_status) {
                    Ok(item) => {
                        let seq = self.next_seq();
                        out.push(frame(
                            "response.output_item.done",
                            json!({"type":"response.output_item.done","sequence_number":seq,"output_index":output_index,"item":item}),
                        ));
                        self.func_item_done.insert(key.clone(), true);
                        self.func_args_done.insert(key, true);
                    }
                    Err(e) => {
                        self.fail_tool_input(&e, out);
                        return;
                    }
                }
                continue;
            }
            if self.func_item_custom.get(&key).copied().unwrap_or(false) {
                let mut input = String::new();
                let mut had_patch = false;
                let mut tail_event: Option<(String, String, usize, String)> = None;
                let mut fail_error: Option<String> = None;
                if let Some(patch) = self.apply_patch_calls.get_mut(&key) {
                    had_patch = true;
                    match patch.finish_arguments(&args) {
                        Ok((tail, full)) => {
                            input = full;
                            if !tail.is_empty() {
                                self.seq += 1;
                                tail_event = Some((
                                    patch.item_id.clone(),
                                    patch.call_id.clone(),
                                    patch.output_index,
                                    tail,
                                ));
                            }
                        }
                        Err(e) => fail_error = Some(e),
                    }
                }
                if let Some(e) = fail_error {
                    self.fail_tool_input(&e, out);
                    return;
                }
                if let Some((item_id, call_id_p, oi, tail)) = tail_event {
                    out.push(frame(
                        "response.custom_tool_call_input.delta",
                        json!({"type":"response.custom_tool_call_input.delta","item_id":item_id,"call_id":call_id_p,"output_index":oi,"sequence_number":self.seq,"delta":tail}),
                    ));
                }
                if had_patch {
                    let seq = self.next_seq();
                    let item_id = self
                        .apply_patch_calls
                        .get(&key)
                        .map(|p| p.item_id.clone())
                        .unwrap_or_default();
                    let call_id_p = self
                        .apply_patch_calls
                        .get(&key)
                        .map(|p| p.call_id.clone())
                        .unwrap_or_default();
                    let oi = self
                        .apply_patch_calls
                        .get(&key)
                        .map(|p| p.output_index)
                        .unwrap_or(0);
                    out.push(frame(
                        "response.custom_tool_call_input.done",
                        json!({"type":"response.custom_tool_call_input.done","item_id":item_id,"call_id":call_id_p,"output_index":oi,"sequence_number":seq,"input":input}),
                    ));
                } else {
                    input = unwrap_custom_tool_input(&args);
                    let seq = self.next_seq();
                    out.push(frame(
                        "response.custom_tool_call_input.done",
                        json!({"type":"response.custom_tool_call_input.done","sequence_number":seq,"item_id":format!("ctc_{call_id}"),"output_index":output_index,"input":input}),
                    ));
                }
                let seq = self.next_seq();
                let mut item = json!({"id":format!("ctc_{call_id}"),"type":"custom_tool_call","status":tool_status,"input":input,"call_id":call_id,"name":""});
                self.tool_index.apply_identity(
                    &mut item,
                    self.func_names.get(&key).map(String::as_str).unwrap_or(""),
                    "",
                );
                out.push(frame(
                    "response.output_item.done",
                    json!({"type":"response.output_item.done","sequence_number":seq,"output_index":output_index,"item":item}),
                ));
                self.func_item_done.insert(key.clone(), true);
                self.func_args_done.insert(key, true);
                continue;
            }
            let seq = self.next_seq();
            out.push(frame(
                "response.function_call_arguments.done",
                json!({"type":"response.function_call_arguments.done","sequence_number":seq,"item_id":format!("fc_{call_id}"),"output_index":output_index,"arguments":args}),
            ));
            let seq = self.next_seq();
            let mut item = json!({"id":format!("fc_{call_id}"),"type":"function_call","status":tool_status,"arguments":args,"call_id":call_id,"name":""});
            self.tool_index.apply_identity(
                &mut item,
                self.func_names.get(&key).map(String::as_str).unwrap_or(""),
                "",
            );
            out.push(frame(
                "response.output_item.done",
                json!({"type":"response.output_item.done","sequence_number":seq,"output_index":output_index,"item":item}),
            ));
            self.func_item_done.insert(key.clone(), true);
            self.func_args_done.insert(key, true);
        }
    }
    fn can_finalize(&self) -> bool {
        if self.tool_input_error.is_some()
            || self.finish_reason.is_empty()
            || (self.msg_item_added.is_empty() && self.func_item_added.is_empty())
        {
            return false;
        }
        for (k, _) in &self.msg_item_added {
            if !self.msg_item_done.get(k).copied().unwrap_or(false) {
                return false;
            }
        }
        for (k, _) in &self.func_item_added {
            if !self.func_item_done.get(k).copied().unwrap_or(false) {
                return false;
            }
        }
        self.reasoning_id.is_empty()
    }
    fn build_completed_event(&mut self) -> String {
        let incomplete = self.is_incomplete();
        let event_type = if incomplete {
            "response.incomplete"
        } else {
            "response.completed"
        };
        let status = if incomplete { "incomplete" } else { "completed" };
        let seq = self.next_seq();
        let mut response = json!({
            "id":self.response_id,
            "object":"response",
            "created_at":self.created,
            "status":status,
            "background":false,
            "error":null
        });
        if let Some(d) = self.incomplete_details() {
            response["incomplete_details"] = d;
        }
        for (k, v) in &self.echo {
            if k == "max_tokens" {
                continue;
            }
            response[k] = v.clone();
        }
        let mut items: Vec<(usize, Value)> = vec![];
        for r in &self.reasonings {
            items.push((
                r.output_index,
                json!({"id":r.id,"type":"reasoning","summary":[{"type":"summary_text","text":r.text}]}),
            ));
        }
        for (i, _) in &self.msg_item_added {
            let text = self.msg_text_buf.get(i).cloned().unwrap_or_default();
            items.push((
                self.msg_output_ix.get(i).copied().unwrap_or(0),
                json!({
                    "id":format!("msg_{}_{}", self.response_id, i),
                    "type":"message",
                    "status":if incomplete {"incomplete"} else {"completed"},
                    "content":[{"type":"output_text","annotations":[],"logprobs":[],"text":text}],
                    "role":"assistant"
                }),
            ));
        }
        for (key, buf) in &self.func_args_buf {
            if !self.func_item_done.get(key).copied().unwrap_or(false) {
                continue;
            }
            let call_id = self.func_call_ids.get(key).cloned().unwrap_or_default();
            let name = self.func_names.get(key).cloned().unwrap_or_default();
            let status = if incomplete { "incomplete" } else { "completed" };
            let oi = self.func_output_ix.get(key).copied().unwrap_or(0);
            if self.tool_index.is_shell(&name) {
                if let Ok(item) = shell_call_item(&call_id, buf, status) {
                    items.push((oi, item));
                }
                continue;
            }
            if self.func_item_custom.get(key).copied().unwrap_or(false) {
                let input = self
                    .apply_patch_calls
                    .get(key)
                    .map(|p| p.decoder.input_string())
                    .unwrap_or_else(|| unwrap_custom_tool_input(buf));
                let mut item = json!({
                    "id":format!("ctc_{call_id}"),
                    "type":"custom_tool_call",
                    "status":status,
                    "input":input,
                    "call_id":call_id,
                    "name":""
                });
                self.tool_index.apply_identity(&mut item, &name, "");
                items.push((oi, item));
                continue;
            }
            let mut item = json!({
                "id":format!("fc_{call_id}"),
                "type":"function_call",
                "status":status,
                "arguments":buf,
                "call_id":call_id,
                "name":""
            });
            self.tool_index.apply_identity(&mut item, &name, "");
            items.push((oi, item));
        }
        items.sort_by_key(|(i, _)| *i);
        if !items.is_empty() {
            response["output"] = Value::Array(items.into_iter().map(|(_, v)| v).collect());
        }
        if self.usage_seen {
            let total = if self.total_tokens == 0 {
                self.prompt_tokens + self.completion_tokens
            } else {
                self.total_tokens
            };
            let mut details_out = Map::new();
            if self.reasoning_tokens > 0 {
                details_out.insert("reasoning_tokens".into(), json!(self.reasoning_tokens));
            }
            let mut usage = Map::new();
            usage.insert("input_tokens".into(), json!(self.prompt_tokens));
            usage.insert(
                "input_tokens_details".into(),
                json!({"cached_tokens":self.cached_tokens}),
            );
            usage.insert("output_tokens".into(), json!(self.completion_tokens));
            if !details_out.is_empty() {
                usage.insert(
                    "output_tokens_details".into(),
                    Value::Object(details_out),
                );
            }
            usage.insert("total_tokens".into(), json!(total));
            response["usage"] = Value::Object(usage);
        }
        frame(
            event_type,
            json!({"type":event_type,"sequence_number":seq,"response":response}),
        )
    }
    pub fn process_line(&mut self, line: &str) -> Vec<String> {
        let mut out = vec![];
        if self.tool_input_error.is_some() || self.completed_emitted {
            return out;
        }
        let mut raw = line.trim();
        if let Some(rest) = raw.strip_prefix("data:") {
            raw = rest.trim();
        }
        raw = raw.trim();
        if raw.is_empty() {
            return out;
        }
        let is_done = raw == "[DONE]";
        if is_done && (!self.started || self.completed_emitted) {
            return out;
        }
        let root: Value = if is_done {
            Value::Null
        } else {
            match serde_json::from_str(raw) {
                Ok(v) => v,
                Err(_) => return out,
            }
        };
        if !is_done {
            if let Some(obj) = root.get("object") {
                if let Some(s) = obj.as_str() {
                    if !s.is_empty() && s != "chat.completion.chunk" {
                        return out;
                    }
                }
            }
            if !root.get("choices").is_some_and(Value::is_array) {
                return out;
            }
        }
        if let Some(usage) = root.get("usage").filter(|u| !u.is_null()) {
            if let Some(v) = usage.get("prompt_tokens").and_then(Value::as_i64) {
                self.prompt_tokens = v;
                self.usage_seen = true;
            }
            if let Some(v) = usage
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_i64)
            {
                self.cached_tokens = v;
                self.usage_seen = true;
            }
            if let Some(v) = usage.get("completion_tokens").and_then(Value::as_i64) {
                self.completion_tokens = v;
                self.usage_seen = true;
            } else if let Some(v) = usage.get("output_tokens").and_then(Value::as_i64) {
                self.completion_tokens = v;
                self.usage_seen = true;
            }
            if let Some(v) = usage
                .get("output_tokens_details")
                .and_then(|d| d.get("reasoning_tokens"))
                .and_then(Value::as_i64)
            {
                self.reasoning_tokens = v;
                self.usage_seen = true;
            } else if let Some(v) = usage
                .get("completion_tokens_details")
                .and_then(|d| d.get("reasoning_tokens"))
                .and_then(Value::as_i64)
            {
                self.reasoning_tokens = v;
                self.usage_seen = true;
            }
            if let Some(v) = usage.get("total_tokens").and_then(Value::as_i64) {
                self.total_tokens = v;
                self.usage_seen = true;
            }
        }
        if !self.started {
            self.response_id = str_of(&root, "id");
            if self.response_id.is_empty() {
                self.response_id = format!("resp_{:x}", super::unix_now());
            }
            self.created = root.get("created").and_then(Value::as_i64).unwrap_or(0);
            if self.created == 0 {
                self.created = super::unix_now();
            }
            self.custom_tool_names = self.tool_index.custom.clone();
            self.msg_text_buf.clear();
            self.reasoning_buf.clear();
            self.reasoning_id.clear();
            self.reasoning_index = 0;
            self.apply_patch_calls.clear();
            self.func_args_buf.clear();
            self.func_names.clear();
            self.func_call_ids.clear();
            self.func_identity_conflicts.clear();
            self.func_output_ix.clear();
            self.func_args_sent.clear();
            self.msg_output_ix.clear();
            self.next_output_ix = 0;
            self.msg_item_added.clear();
            self.msg_content_added.clear();
            self.msg_item_done.clear();
            self.func_item_added.clear();
            self.func_item_custom.clear();
            self.func_args_done.clear();
            self.func_item_done.clear();
            self.prompt_tokens = 0;
            self.cached_tokens = 0;
            self.completion_tokens = 0;
            self.total_tokens = 0;
            self.reasoning_tokens = 0;
            self.finish_reason.clear();
            self.usage_seen = false;
            self.completed_emitted = false;
            self.completion_pending = false;
            self.prop_mark_usage_reset(root.get("usage"));
            let seq = self.next_seq();
            let mut created = json!({"type":"response.created","sequence_number":seq,"response":{"id":self.response_id,"object":"response","created_at":self.created,"status":"in_progress","background":false,"error":null,"output":[]}});
            if !self.model.is_empty() {
                created["response"]["model"] = json!(self.model);
            }
            out.push(frame("response.created", created));
            let seq = self.next_seq();
            let mut inprog = json!({"type":"response.in_progress","sequence_number":seq,"response":{"id":self.response_id,"object":"response","created_at":self.created,"status":"in_progress","output":[]}});
            if !self.model.is_empty() {
                inprog["response"]["model"] = json!(self.model);
            }
            out.push(frame("response.in_progress", inprog));
            self.started = true;
        }
        if is_done {
            self.finalize_open_items(&mut out);
            if self.tool_input_error.is_some() {
                return out;
            }
            let active = self
                .func_item_added
                .keys()
                .any(|k| !self.func_item_done.get(k).copied().unwrap_or(false));
            if active {
                return out;
            }
            if self.msg_item_added.is_empty() && self.func_item_added.is_empty() {
                return out;
            }
            self.completed_emitted = true;
            let ev = self.build_completed_event();
            out.push(ev);
            return out;
        }
        if let Some(choices) = root.get("choices").and_then(Value::as_array) {
            for choice in choices {
                let idx = choice.get("index").and_then(Value::as_i64).unwrap_or(0);
                if let Some(delta) = choice.get("delta") {
                    let mut rc = str_of(delta, "reasoning_content");
                    if rc.is_empty() {
                        rc = str_of(delta, "reasoning");
                    }
                    if !rc.is_empty() {
                        if self.reasoning_id.is_empty() {
                            self.reasoning_id = format!("rs_{}_{}", self.response_id, idx);
                            self.reasoning_index = self.alloc_output();
                            let seq = self.next_seq();
                            out.push(frame(
                                "response.output_item.added",
                                json!({"type":"response.output_item.added","sequence_number":seq,"output_index":self.reasoning_index,"item":{"id":self.reasoning_id,"type":"reasoning","status":"in_progress","summary":[]}}),
                            ));
                            let seq = self.next_seq();
                            out.push(frame(
                                "response.reasoning_summary_part.added",
                                json!({"type":"response.reasoning_summary_part.added","sequence_number":seq,"item_id":self.reasoning_id,"output_index":self.reasoning_index,"summary_index":0,"part":{"type":"summary_text","text":""}}),
                            ));
                        }
                        self.reasoning_buf.push_str(&rc);
                        let seq = self.next_seq();
                        out.push(frame(
                            "response.reasoning_summary_text.delta",
                            json!({"type":"response.reasoning_summary_text.delta","sequence_number":seq,"item_id":self.reasoning_id,"output_index":self.reasoning_index,"summary_index":0,"delta":rc}),
                        ));
                    }
                    let content = str_of(delta, "content");
                    if !content.is_empty() {
                        if !self.reasoning_id.is_empty() {
                            self.stop_reasoning(&mut out);
                            self.reasoning_buf.clear();
                        }
                        let msg_output_index = match self.msg_output_ix.get(&idx) {
                            Some(ix) => *ix,
                            None => {
                                let ix = self.alloc_output();
                                self.msg_output_ix.insert(idx, ix);
                                ix
                            }
                        };
                        if !self.msg_item_added.get(&idx).copied().unwrap_or(false) {
                            let seq = self.next_seq();
                            out.push(frame(
                                "response.output_item.added",
                                json!({"type":"response.output_item.added","sequence_number":seq,"output_index":msg_output_index,"item":{"id":format!("msg_{}_{}", self.response_id, idx),"type":"message","status":"in_progress","content":[],"role":"assistant"}}),
                            ));
                            self.msg_item_added.insert(idx, true);
                        }
                        if !self.msg_content_added.get(&idx).copied().unwrap_or(false) {
                            let seq = self.next_seq();
                            out.push(frame(
                                "response.content_part.added",
                                json!({"type":"response.content_part.added","sequence_number":seq,"item_id":format!("msg_{}_{}", self.response_id, idx),"output_index":msg_output_index,"content_index":0,"part":{"type":"output_text","annotations":[],"logprobs":[],"text":""}}),
                            ));
                            self.msg_content_added.insert(idx, true);
                        }
                        let seq = self.next_seq();
                        out.push(frame(
                            "response.output_text.delta",
                            json!({"type":"response.output_text.delta","sequence_number":seq,"item_id":format!("msg_{}_{}", self.response_id, idx),"output_index":msg_output_index,"content_index":0,"delta":content,"logprobs":[]}),
                        ));
                        self.msg_text_buf.entry(idx).or_default().push_str(&content);
                    }
                    if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                        if !tcs.is_empty() {
                            if !self.reasoning_id.is_empty() {
                                self.stop_reasoning(&mut out);
                                self.reasoning_buf.clear();
                            }
                            self.emit_message_item_done(idx, &mut out);
                            for (pos, tc) in tcs.iter().enumerate() {
                                let tool_index = tc
                                    .get("index")
                                    .and_then(Value::as_i64)
                                    .map(|n| n as usize)
                                    .unwrap_or(pos);
                                let key = format!("{idx}:{tool_index}");
                                if !self.func_args_buf.contains_key(&key) {
                                    self.func_args_buf.insert(key.clone(), String::new());
                                    let ix = self.alloc_output();
                                    self.func_output_ix.insert(key.clone(), ix);
                                }
                                let new_id = str_of(tc, "id");
                                let new_name = self.tool_index.canonical_name(
                                    &str_of(tc.get("function").unwrap_or(&Value::Null), "name"),
                                );
                                let old_id = self.func_call_ids.get(&key).cloned().unwrap_or_default();
                                let old_name = self.tool_index.canonical_name(
                                    self.func_names.get(&key).map(String::as_str).unwrap_or(""),
                                );
                                if !new_id.is_empty() && !old_id.is_empty() && new_id != old_id {
                                    self.func_identity_conflicts.insert(key.clone(), true);
                                }
                                if self.tool_index.is_apply_patch(&old_name)
                                    || self.tool_index.is_apply_patch(&new_name)
                                {
                                    if self.func_identity_conflicts.get(&key).copied().unwrap_or(false)
                                        || (!new_name.is_empty()
                                            && !old_name.is_empty()
                                            && new_name != old_name)
                                    {
                                        self.fail_tool_input(
                                            "conflicting apply_patch call identity",
                                            &mut out,
                                        );
                                        break;
                                    }
                                }
                                if !new_id.is_empty() && old_id.is_empty() {
                                    self.func_call_ids.insert(key.clone(), new_id);
                                }
                                let name_chunk = str_of(
                                    tc.get("function").unwrap_or(&Value::Null),
                                    "name",
                                );
                                if !name_chunk.is_empty()
                                    && !self.func_item_added.get(&key).copied().unwrap_or(false)
                                {
                                    self.func_names.insert(key.clone(), name_chunk);
                                }
                                if let Some(args) = tc
                                    .get("function")
                                    .and_then(|f| f.get("arguments"))
                                {
                                    let s = match args {
                                        Value::String(s) => s.clone(),
                                        Value::Null => String::new(),
                                        other => other.to_string(),
                                    };
                                    if !s.is_empty() {
                                        self.func_args_buf.entry(key.clone()).or_default().push_str(&s);
                                    }
                                }
                                self.emit_tool_item(&key, false, &mut out);
                                self.emit_pending_function_args(&key, &mut out);
                                if self.tool_input_error.is_some() {
                                    break;
                                }
                            }
                        }
                    }
                }
                if self.tool_input_error.is_some() {
                    return out;
                }
                let fr = str_of(choice, "finish_reason");
                if !fr.is_empty() {
                    self.finish_reason = fr;
                    self.finalize_open_items(&mut out);
                    self.completion_pending = self.can_finalize();
                }
                if self.tool_input_error.is_some() {
                    return out;
                }
            }
        }
        out
    }
    fn prop_mark_usage_reset(&mut self, _u: Option<&Value>) {}
    pub fn finalize_eof(&mut self) -> Vec<String> {
        if self.tool_input_error.is_some() || self.completed_emitted || !self.started {
            return vec![];
        }
        let apply_patch_enabled = self
            .tool_index
            .by_chat
            .keys()
            .any(|n| self.tool_index.is_apply_patch(n));
        if !apply_patch_enabled {
            return self.process_line("[DONE]");
        }
        if self.can_finalize() {
            self.completed_emitted = true;
            return vec![self.build_completed_event()];
        }
        self.tool_input_error = Some("upstream apply_patch stream ended before protocol completion".into());
        self.seq += 1;
        let seq = self.seq;
        vec![frame(
            "response.failed",
            apply_patch_failure(&self.response_id, seq),
        )]
    }
}

pub fn responses_non_stream(
    original: &Value,
    translated: &Value,
    root: &Value,
) -> Value {
    let request_for_ns = if original.is_object() && !original.is_null() {
        original
    } else {
        translated
    };
    let tool_index = ToolIndex::new(request_for_ns);
    let finish_reason = root
        .get("choices")
        .and_then(|c| c.get(0))
        .map(|c| str_of(c, "finish_reason"))
        .unwrap_or_default();
    let (is_incomplete, incomplete_details) = match finish_reason.as_str() {
        "length" | "max_tokens" => (true, Some(json!({"reason":"max_output_tokens"}))),
        "content_filter" => (true, Some(json!({"reason":"content_filter"}))),
        _ => (false, None),
    };
    let status = if is_incomplete { "incomplete" } else { "completed" };
    let mut resp = json!({
        "id":"",
        "object":"response",
        "created_at":0,
        "status":status,
        "background":false,
        "error":null,
        "incomplete_details":incomplete_details
    });
    let id = {
        let s = str_of(root, "id");
        if s.is_empty() {
            format!("resp_{:x}", super::unix_now())
        } else {
            s
        }
    };
    resp["id"] = json!(id);
    let created = root.get("created").and_then(Value::as_i64).unwrap_or(0);
    resp["created_at"] = json!(if created == 0 { super::unix_now() } else { created });
    let mut echo = request_echo_fields(request_for_ns);
    if !echo.contains_key("max_output_tokens") {
        if let Some(mt) = echo.get("max_tokens").cloned() {
            echo.insert("max_output_tokens".into(), mt);
        }
    }
    if !echo.contains_key("model") {
        if let Some(m) = root.get("model") {
            echo.insert("model".into(), m.clone());
        }
    }
    {
        let mut rmap = resp.as_object_mut().unwrap().clone();
        apply_echo(&mut rmap, None, &echo, true);
        resp = Value::Object(rmap);
    }
    let mut output_items = vec![];
    let msg0 = root
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"));
    let mut rc = msg0.map(|m| str_of(m, "reasoning_content")).unwrap_or_default();
    if rc.is_empty() {
        rc = msg0.map(|m| str_of(m, "reasoning")).unwrap_or_default();
    }
    let mut include_reasoning = !rc.is_empty();
    if !include_reasoning {
        include_reasoning = echo.contains_key("reasoning");
    }
    if include_reasoning {
        let rid = id.strip_prefix("resp_").unwrap_or(&id);
        let mut summary = vec![];
        if !rc.is_empty() {
            summary.push(json!({"type":"summary_text","text":rc}));
        }
        output_items.push(json!({"id":format!("rs_{rid}"),"type":"reasoning","encrypted_content":"","summary":summary}));
    }
    let mut tool_error: Option<String> = None;
    if let Some(choices) = root.get("choices").and_then(Value::as_array) {
        for choice in choices {
            let cidx = choice.get("index").and_then(Value::as_i64).unwrap_or(0);
            if let Some(msg) = choice.get("message") {
                if let Some(content) = msg.get("content").and_then(Value::as_str) {
                    if !content.is_empty() {
                        output_items.push(json!({
                            "id":format!("msg_{id}_{cidx}"),
                            "type":"message",
                            "status":if is_incomplete {"incomplete"} else {"completed"},
                            "content":[{"type":"output_text","annotations":[],"logprobs":[],"text":content}],
                            "role":"assistant"
                        }));
                    }
                }
                if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                    for (tci, tc) in tcs.iter().enumerate() {
                        let mut call_id = str_of(tc, "id");
                        if call_id.is_empty() {
                            call_id = format!("call_{id}_{cidx}_{tci}");
                        }
                        let name = tool_index
                            .canonical_name(&str_of(tc.get("function").unwrap_or(&Value::Null), "name"));
                        let args = str_of(tc.get("function").unwrap_or(&Value::Null), "arguments");
                        let tool_status = if is_incomplete { "incomplete" } else { "completed" };
                        if tool_index.is_shell(&name) {
                            match shell_call_item(&call_id, &args, tool_status) {
                                Ok(item) => output_items.push(item),
                                Err(e) => {
                                    tool_error = Some(e);
                                    break;
                                }
                            }
                            continue;
                        }
                        if tool_index.custom.contains(&name) {
                            let input = if tool_index.is_apply_patch(&name) {
                                match unwrap_input(&args) {
                                    Ok(full) => full,
                                    Err(e) => {
                                        tool_error = Some(e);
                                        break;
                                    }
                                }
                            } else {
                                unwrap_custom_tool_input(&args)
                            };
                            let mut item = json!({
                                "id":format!("ctc_{call_id}"),
                                "type":"custom_tool_call",
                                "status":tool_status,
                                "input":input,
                                "call_id":call_id,
                                "name":""
                            });
                            tool_index.apply_identity(&mut item, &name, "");
                            output_items.push(item);
                            continue;
                        }
                        let mut item = json!({
                            "id":format!("fc_{call_id}"),
                            "type":"function_call",
                            "status":tool_status,
                            "arguments":args,
                            "call_id":call_id,
                            "name":""
                        });
                        tool_index.apply_identity(&mut item, &name, "");
                        output_items.push(item);
                    }
                    if tool_error.is_some() {
                        break;
                    }
                }
            }
        }
    }
    if let Some(_e) = tool_error {
        return json!({
            "id":id,
            "object":"response",
            "status":"failed",
            "error":{
                "type":"server_error",
                "code":"invalid_tool_arguments",
                "message":"Invalid apply_patch tool arguments received from upstream.",
                "param":null
            }
        });
    }
    if !output_items.is_empty() {
        resp["output"] = Value::Array(output_items);
    }
    if let Some(usage) = root.get("usage").filter(|u| u.is_object()) {
        let has_common = usage.get("prompt_tokens").is_some()
            || usage.get("completion_tokens").is_some()
            || usage.get("total_tokens").is_some();
        if has_common {
            let num = |k: &str| usage.get(k).and_then(Value::as_i64).unwrap_or(0);
            let mut u = Map::new();
            u.insert("input_tokens".into(), json!(num("prompt_tokens")));
            if let Some(c) = usage
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_i64)
            {
                u.insert("input_tokens_details".into(), json!({"cached_tokens":c}));
            }
            u.insert("output_tokens".into(), json!(num("completion_tokens")));
            let reasoning = usage
                .get("output_tokens_details")
                .and_then(|d| d.get("reasoning_tokens"))
                .and_then(Value::as_i64)
                .or_else(|| {
                    usage
                        .get("completion_tokens_details")
                        .and_then(|d| d.get("reasoning_tokens"))
                        .and_then(Value::as_i64)
                });
            if let Some(r) = reasoning {
                u.insert("output_tokens_details".into(), json!({"reasoning_tokens":r}));
            }
            u.insert("total_tokens".into(), json!(num("total_tokens")));
            resp["usage"] = Value::Object(u);
        } else {
            resp["usage"] = usage.clone();
        }
    }
    resp
}
