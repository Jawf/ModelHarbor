use super::util::*;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const TOOL_RESULT_IMAGE_PLACEHOLDER: &str =
    "[Tool returned image content; the images follow in the next user message.]";
const TOOL_RESULT_IMAGE_RELAY_NOTICE: &str = "Images returned by the preceding tool call(s):";

fn b64_decode(input: &[u8]) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = vec![];
    let mut buf = 0u32;
    let mut bits = 0u32;
    let mut padding = 0usize;
    for &c in input {
        if c == b'=' {
            padding += 1;
            if padding > 2 {
                return None;
            }
            continue;
        }
        if padding > 0 {
            return None;
        }
        let v = val(c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if bits >= 6 {
        return None;
    }
    Some(out)
}
pub(super) fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(T[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(T[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn content_part(part: &Value) -> Option<Value> {
    let typ = str_of(part, "type");
    match typ.as_str() {
        "text" => {
            let text = str_of(part, "text");
            if text.trim().is_empty() || is_attribution(&text) {
                return None;
            }
            Some(json!({"type":"text","text":text}))
        }
        "image" => {
            let mut url = String::new();
            if let Some(source) = part.get("source") {
                match str_of(source, "type").as_str() {
                    "base64" => {
                        let mut media = str_of(source, "media_type");
                        if media.is_empty() {
                            media = "application/octet-stream".into();
                        }
                        let data = str_of(source, "data");
                        if !data.is_empty() {
                            url = format!("data:{media};base64,{data}");
                        }
                    }
                    "url" => url = str_of(source, "url"),
                    _ => {}
                }
            }
            if url.is_empty() {
                url = str_of(part, "url");
            }
            if url.is_empty() {
                return None;
            }
            Some(json!({"type":"image_url","image_url":{"url":url}}))
        }
        "document" | "container_upload" => {
            let source = part.get("source");
            let media = source
                .map(|s| str_of(s, "media_type"))
                .unwrap_or_default();
            let mut data = vec![];
            if source.map(|s| str_of(s, "type")) == Some("base64".into()) {
                let raw = source.map(|s| str_of(s, "data")).unwrap_or_default();
                let raw: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
                let Some(decoded) = b64_decode(raw.as_bytes()) else {
                    return None;
                };
                data = decoded;
            }
            if data.is_empty() {
                return None;
            }
            let media = if media.is_empty() {
                "application/octet-stream".into()
            } else {
                media
            };
            let filename = str_of(part, "filename");
            Some(json!({
                "type":"file",
                "file":{
                    "filename":filename,
                    "file_data":format!("data:{media};base64,{}", b64_encode(&data))
                }
            }))
        }
        _ => None,
    }
}

fn tool_result_content(content: Option<&Value>) -> (Value, Vec<Value>) {
    let Some(content) = content else {
        return (json!(""), vec![]);
    };
    match content {
        Value::String(s) => (json!(s), vec![]),
        Value::Array(items) => {
            let mut parts: Vec<String> = vec![];
            let mut images: Vec<Value> = vec![];
            for item in items {
                if let Some(s) = item.as_str() {
                    parts.push(s.to_owned());
                } else if item.is_object() && str_of(item, "type") == "text" {
                    parts.push(str_of(item, "text"));
                } else if item.is_object() && str_of(item, "type") == "image" {
                    if let Some(v) = content_part(item) {
                        images.push(v);
                    } else {
                        parts.push(item.to_string());
                    }
                } else if item.get("text").is_some_and(Value::is_string) {
                    parts.push(str_of(item, "text"));
                } else {
                    parts.push(item.to_string());
                }
            }
            let joined = parts.join("\n\n");
            if joined.trim().is_empty() {
                if !images.is_empty() {
                    return (json!(TOOL_RESULT_IMAGE_PLACEHOLDER), images);
                }
                return (json!(content.to_string()), vec![]);
            }
            (json!(joined), images)
        }
        Value::Object(_) => {
            if str_of(content, "type") == "image" {
                if let Some(v) = content_part(content) {
                    return (json!(TOOL_RESULT_IMAGE_PLACEHOLDER), vec![v]);
                }
            }
            if content.get("text").is_some_and(Value::is_string) {
                return (json!(str_of(content, "text")), vec![]);
            }
            (json!(content.to_string()), vec![])
        }
        other => (json!(other.to_string()), vec![]),
    }
}

#[derive(Default)]
struct ClaudeDrops {
    turn: String,
    first: String,
}
impl ClaudeDrops {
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

pub fn claude_request(model: &str, root: &Value, stream: bool) -> std::result::Result<Value, String> {
    let mut drops = ClaudeDrops::default();
    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("messages".into(), json!([]));

    if let Some(mt) = root.get("max_tokens") {
        out.insert("max_tokens".into(), json!(mt.as_i64().unwrap_or_else(|| mt.as_f64().map(|f| f as i64).unwrap_or(0))));
    }
    if let Some(t) = root.get("temperature") {
        out.insert("temperature".into(), json!(t.as_f64().unwrap_or(0.0)));
    } else if let Some(p) = root.get("top_p") {
        out.insert("top_p".into(), json!(p.as_f64().unwrap_or(0.0)));
    }
    if let Some(Value::Array(stops)) = root.get("stop_sequences") {
        let list: Vec<String> = stops.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect();
        if !list.is_empty() {
            out.insert("stop".into(), Value::Array(list.into_iter().map(Value::String).collect()));
        }
    }
    out.insert("stream".into(), json!(stream));

    if let Some(tc) = root.get("thinking").filter(|t| t.is_object()) {
        let effort_from_output_config = root
            .get("output_config")
            .and_then(|o| o.get("effort"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        match str_of(tc, "type").as_str() {
            "enabled" => {
                if let Some(b) = tc.get("budget_tokens") {
                    let budget = b.as_i64().unwrap_or_else(|| b.as_f64().map(|f| f as i64).unwrap_or(0));
                    if let Some(level) = convert_budget_to_level(budget) {
                        out.insert("reasoning_effort".into(), json!(level));
                    }
                } else if let Some(level) = effort_from_output_config {
                    out.insert("reasoning_effort".into(), json!(level));
                } else if let Some(level) = convert_budget_to_level(-1) {
                    out.insert("reasoning_effort".into(), json!(level));
                }
            }
            "adaptive" | "auto" => {
                let level = effort_from_output_config.unwrap_or_else(|| "xhigh".into());
                out.insert("reasoning_effort".into(), json!(level));
            }
            "disabled" => {
                if let Some(level) = convert_budget_to_level(0) {
                    out.insert("reasoning_effort".into(), json!(level));
                }
            }
            _ => {}
        }
    }

    let mut messages: Vec<Value> = vec![];
    let mut system_items: Vec<Value> = vec![];
    if let Some(system) = root.get("system") {
        match system {
            Value::String(s) => {
                if !s.is_empty() && !is_attribution(s) {
                    system_items.push(json!({"type":"text","text":s}));
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(v) = content_part(item) {
                        system_items.push(v);
                    }
                }
            }
            _ => {}
        }
    }
    if !system_items.is_empty() {
        messages.push(json!({"role":"system","content":Value::Array(system_items)}));
    }

    let mut pending_tool_use_ids: Vec<String> = vec![];
    let mut pending_sys_reminders: Vec<Value> = vec![];
    let mut tool_name_by_id: HashMap<String, String> = HashMap::new();

    if let Some(Value::Array(in_messages)) = root.get("messages") {
        for message in in_messages {
            let role = str_of(message, "role");
            let mut content = message.get("content").cloned().unwrap_or(Value::Null);
            if role == "system" {
                if let Some(reminder) = claude_system_reminder_text(&content) {
                    let msg = json!({"role":"user","content":[{"type":"text","text":reminder}]});
                    if !pending_tool_use_ids.is_empty() {
                        pending_sys_reminders.push(msg);
                    } else {
                        messages.push(msg);
                    }
                }
                continue;
            }
            if let Value::Array(_arr) = &content {
                if role == "user" && !pending_tool_use_ids.is_empty() {
                    let aligned = align_claude_tool_results(&content, &pending_tool_use_ids);
                    content = aligned;
                }
                let preceding_pending = !pending_tool_use_ids.is_empty();
                pending_tool_use_ids.clear();
                let mut content_items: Vec<Value> = vec![];
                let mut reasoning_parts: Vec<String> = vec![];
                let mut tool_calls: Vec<Value> = vec![];
                let mut tool_results: Vec<Value> = vec![];
                let mut relayed_images: Vec<Value> = vec![];
                let arr = content.as_array().cloned().unwrap_or_default();
                for part in &arr {
                    let pt = str_of(part, "type");
                    match pt.as_str() {
                        "thinking" => {
                            if role == "assistant" {
                                let text = get_thinking_text(part);
                                if !text.trim().is_empty() {
                                    reasoning_parts.push(text);
                                }
                            }
                        }
                        "redacted_thinking" => {}
                        "text" | "image" | "document" | "container_upload" => {
                            if let Some(v) = content_part(part) {
                                content_items.push(v);
                            } else if role == "user" && pt != "text" {
                                drops.drop_part(&pt);
                            }
                        }
                        "tool_use" => {
                            if role == "assistant" {
                                let id = str_of(part, "id");
                                let name = str_of(part, "name");
                                if !id.is_empty() {
                                    pending_tool_use_ids.push(id.clone());
                                    if !name.is_empty() {
                                        tool_name_by_id.insert(id.clone(), name.clone());
                                    }
                                }
                                let args = match part.get("input") {
                                    Some(v) if !v.is_null() => v.to_string(),
                                    _ => "{}".into(),
                                };
                                tool_calls.push(json!({
                                    "id":id,
                                    "type":"function",
                                    "function":{"name":name,"arguments":args}
                                }));
                            }
                        }
                        "tool_result" => {
                            let tool_use_id = str_of(part, "tool_use_id");
                            let mut msg = Map::new();
                            msg.insert("role".into(), json!("tool"));
                            msg.insert("tool_call_id".into(), json!(tool_use_id));
                            if let Some(name) = tool_name_by_id.get(&tool_use_id) {
                                if !name.is_empty() {
                                    msg.insert("name".into(), json!(name));
                                }
                            }
                            let (content_val, images) = tool_result_content(part.get("content"));
                            msg.insert("content".into(), content_val);
                            relayed_images.extend(images);
                            tool_results.push(Value::Object(msg));
                        }
                        _ => {}
                    }
                }
                let reasoning_content = reasoning_parts.join("\n\n");
                let has_content = !content_items.is_empty();
                let has_reasoning = !reasoning_content.is_empty();
                let has_tool_calls = !tool_calls.is_empty();
                let has_tool_results = !tool_results.is_empty();
                if role == "user" {
                    drops.end_turn(content_items.len() + tool_results.len());
                }
                if preceding_pending && !has_tool_results && !pending_sys_reminders.is_empty() {
                    messages.append(&mut pending_sys_reminders);
                }
                messages.extend(tool_results);
                if !relayed_images.is_empty() {
                    let mut relay: Vec<Value> = vec![json!({"type":"text","text":TOOL_RESULT_IMAGE_RELAY_NOTICE})];
                    relay.extend(relayed_images);
                    if role == "user" && has_content {
                        let mut merged = relay;
                        merged.extend(content_items);
                        content_items = merged;
                    } else {
                        messages.push(json!({"role":"user","content":relay}));
                    }
                }
                if !pending_sys_reminders.is_empty() {
                    messages.append(&mut pending_sys_reminders);
                }
                if role == "assistant" {
                    if has_content || has_reasoning || has_tool_calls {
                        let mut msg = Map::new();
                        msg.insert("role".into(), json!("assistant"));
                        if has_content {
                            msg.insert("content".into(), Value::Array(content_items));
                        } else {
                            msg.insert("content".into(), json!(""));
                        }
                        if has_reasoning {
                            msg.insert("reasoning_content".into(), json!(reasoning_content));
                        }
                        if has_tool_calls {
                            msg.insert("tool_calls".into(), Value::Array(tool_calls));
                        }
                        messages.push(Value::Object(msg));
                    }
                } else if has_content {
                    messages.push(json!({"role":role,"content":Value::Array(content_items)}));
                }
            } else if let Value::String(s) = content {
                messages.push(json!({"role":role,"content":s}));
            }
        }
    }
    if !pending_sys_reminders.is_empty() {
        messages.extend(pending_sys_reminders);
    }
    if !messages.is_empty() {
        align_openai_tool_call_messages(&mut messages, &[]);
        out.insert("messages".into(), Value::Array(messages));
    }

    if let Some(Value::Array(tools)) = root.get("tools") {
        let mut tool_items = vec![];
        for tool in tools {
            let params = match tool.get("input_schema") {
                Some(v) if !v.is_null() => normalize_object_schema_properties(v.clone()),
                _ => json!({"type":"object","properties":{}}),
            };
            tool_items.push(json!({
                "type":"function",
                "function":{
                    "name":str_of(tool, "name"),
                    "description":str_of(tool, "description"),
                    "parameters":params
                }
            }));
        }
        if !tool_items.is_empty() {
            out.insert("tools".into(), Value::Array(tool_items));
        }
    }

    if let Some(tc) = root.get("tool_choice").filter(|v| !v.is_null()) {
        let mut choice_type = str_of(tc, "type");
        if choice_type.is_empty() {
            if let Some(s) = tc.as_str() {
                choice_type = s.to_owned();
            }
        }
        let choice = match choice_type.as_str() {
            "auto" => json!("auto"),
            "any" => json!("required"),
            "none" => json!("none"),
            "tool" => {
                let name = str_of(tc, "name");
                if !name.is_empty() {
                    json!({"type":"function","function":{"name":name}})
                } else {
                    json!("none")
                }
            }
            _ => json!("none"),
        };
        out.insert("tool_choice".into(), choice);
        if tc.get("disable_parallel_tool_use") == Some(&Value::Bool(true)) {
            out.insert("parallel_tool_calls".into(), json!(false));
        }
    }
    if let Some(user) = root.get("user") {
        out.insert(
            "user".into(),
            json!(user.as_str().map(str::to_owned).unwrap_or_else(|| user.to_string())),
        );
    }
    drops.finish()?;
    Ok(Value::Object(out))
}

fn collect_reasoning(obj: &Value) -> Vec<String> {
    for key in ["reasoning_content", "reasoning", "reasoning_details"] {
        if let Some(v) = obj.get(key) {
            let texts = collect_reasoning_texts(v);
            if !texts.is_empty() {
                return texts;
            }
        }
    }
    vec![]
}

#[derive(Clone, Default)]
struct ToolAccum {
    id: String,
    name: String,
    arguments: String,
    start_emitted: bool,
}
#[derive(Clone)]
struct Interleaved {
    kind: String,
    text: String,
}

pub struct ClaudeStream {
    message_id: String,
    model: String,
    created_at: i64,
    tool_name_map: HashMap<String, String>,
    #[allow(dead_code)]
    tool_name_map_resolved: bool,
    saw_tool_call: bool,
    content_accumulator: String,
    tool_accums: HashMap<i64, ToolAccum>,
    text_started: bool,
    thinking_started: bool,
    finish_reason: String,
    blocks_stopped: bool,
    message_delta_sent: bool,
    message_started: bool,
    message_stop_sent: bool,
    tool_block_indexes: HashMap<i64, i64>,
    omitted_indexes: HashMap<usize, i64>,
    text_block_index: i64,
    thinking_block_index: i64,
    next_block_index: i64,
    open_tool_call_index: i64,
    interleaved: Vec<Interleaved>,
    usage_input: i64,
    usage_output: i64,
    usage_cached: i64,
    usage_cache_write: i64,
    stream_resolved: bool,
    stream_requested: bool,
}

fn anth_frame(event: &str, payload: &Value) -> String {
    format!("event: {event}\ndata: {payload}\n\n")
}
fn map_finish(reason: &str) -> &'static str {
    match reason {
        "stop" => "end_turn",
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        "content_filter" => "end_turn",
        "function_call" => "tool_use",
        _ => "end_turn",
    }
}
fn map_nonstream_finish(reason: &str, has_tool_call: bool) -> &'static str {
    if has_tool_call && reason != "length" && reason != "content_filter" {
        "tool_use"
    } else {
        map_finish(reason)
    }
}

impl ClaudeStream {
    pub fn new(original: &Value) -> Self {
        let tool_name_map = tool_name_map_from_claude(original);
        Self {
            message_id: String::new(),
            model: String::new(),
            created_at: 0,
            tool_name_map,
            tool_name_map_resolved: true,
            saw_tool_call: false,
            content_accumulator: String::new(),
            tool_accums: HashMap::new(),
            text_started: false,
            thinking_started: false,
            finish_reason: String::new(),
            blocks_stopped: false,
            message_delta_sent: false,
            message_started: false,
            message_stop_sent: false,
            tool_block_indexes: HashMap::new(),
            omitted_indexes: HashMap::new(),
            text_block_index: -1,
            thinking_block_index: -1,
            next_block_index: 0,
            open_tool_call_index: -1,
            interleaved: vec![],
            usage_input: 0,
            usage_output: 0,
            usage_cached: 0,
            usage_cache_write: 0,
            stream_resolved: false,
            stream_requested: false,
        }
    }
    fn has_valid_tool_call_arguments(&self) -> bool {
        for acc in self.tool_accums.values() {
            if !acc.start_emitted && acc.name.is_empty() && acc.id.is_empty() && acc.arguments.is_empty() {
                continue;
            }
            if acc.arguments.is_empty() {
                continue;
            }
            let s = acc.arguments.trim();
            if s.is_empty() {
                return false;
            }
            if s == "{}" {
                continue;
            }
            if !valid_json_object_args(s) {
                return false;
            }
        }
        true
    }
    fn effective_finish_reason(&self) -> String {
        if self.finish_reason == "length" || self.finish_reason == "content_filter" {
            return self.finish_reason.clone();
        }
        if self.saw_tool_call {
            return if self.has_valid_tool_call_arguments() {
                "tool_calls".into()
            } else {
                "length".into()
            };
        }
        self.finish_reason.clone()
    }
    fn terminal_finish_reason(&self) -> String {
        let r = self.effective_finish_reason();
        if r.is_empty() { "stop".into() } else { r }
    }
    fn tool_block_index(&mut self, openai_index: i64) -> i64 {
        if let Some(v) = self.tool_block_indexes.get(&openai_index) {
            return *v;
        }
        let idx = self.next_block_index;
        self.next_block_index += 1;
        self.tool_block_indexes.insert(openai_index, idx);
        idx
    }
    fn stop_thinking(&mut self, out: &mut Vec<String>) {
        if !self.thinking_started {
            return;
        }
        out.push(anth_frame(
            "content_block_stop",
            &json!({"type":"content_block_stop","index":self.thinking_block_index}),
        ));
        self.thinking_started = false;
        self.thinking_block_index = -1;
    }
    fn stop_text(&mut self, out: &mut Vec<String>) {
        if !self.text_started {
            return;
        }
        out.push(anth_frame(
            "content_block_stop",
            &json!({"type":"content_block_stop","index":self.text_block_index}),
        ));
        self.text_started = false;
        self.text_block_index = -1;
    }
    fn emit_tool_use_start(&mut self, openai_index: i64, out: &mut Vec<String>) {
        self.stop_thinking(out);
        self.stop_text(out);
        let block_index = self.tool_block_index(openai_index);
        let (id, name) = {
            let acc = self.tool_accums.get(&openai_index).unwrap();
            (sanitize_claude_tool_id(&acc.id), acc.name.clone())
        };
        out.push(anth_frame(
            "content_block_start",
            &json!({
                "type":"content_block_start",
                "index":block_index,
                "content_block":{"type":"tool_use","id":id,"name":name,"input":{}}
            }),
        ));
        if let Some(acc) = self.tool_accums.get_mut(&openai_index) {
            acc.start_emitted = true;
        }
        self.saw_tool_call = true;
        self.open_tool_call_index = openai_index;
    }
    fn emit_belated_tool_use_start(&mut self, openai_index: i64, out: &mut Vec<String>) -> bool {
        let Some(acc) = self.tool_accums.get(&openai_index) else {
            return false;
        };
        if acc.start_emitted {
            return true;
        }
        if acc.name.is_empty() && acc.id.is_empty() && acc.arguments.is_empty() {
            return false;
        }
        if acc.name.is_empty() {
            if let Some(a) = self.tool_accums.get_mut(&openai_index) {
                a.name = format!("tool_{openai_index}");
            }
        }
        self.emit_tool_use_start(openai_index, out);
        true
    }
    fn finalize_single_tool_call(&mut self, openai_index: i64, out: &mut Vec<String>) {
        if !self.tool_accums.contains_key(&openai_index) {
            return;
        }
        if !self.tool_accums.get(&openai_index).unwrap().start_emitted
            && !self.emit_belated_tool_use_start(openai_index, out)
        {
            return;
        }
        let block_index = self.tool_block_index(openai_index);
        let args = self
            .tool_accums
            .get(&openai_index)
            .map(|a| a.arguments.clone())
            .unwrap_or_default();
        if !args.is_empty() {
            out.push(anth_frame(
                "content_block_delta",
                &json!({
                    "type":"content_block_delta",
                    "index":block_index,
                    "delta":{"type":"input_json_delta","partial_json":fix_json(&args)}
                }),
            ));
        }
        out.push(anth_frame(
            "content_block_stop",
            &json!({"type":"content_block_stop","index":block_index}),
        ));
        self.tool_block_indexes.remove(&openai_index);
        self.open_tool_call_index = -1;
    }
    fn emit_buffered_interleaved(&mut self, out: &mut Vec<String>) {
        let chunks = std::mem::take(&mut self.interleaved);
        for chunk in chunks {
            if chunk.text.is_empty() {
                continue;
            }
            let idx = self.next_block_index;
            self.next_block_index += 1;
            match chunk.kind.as_str() {
                "thinking" => {
                    out.push(anth_frame(
                        "content_block_start",
                        &json!({"type":"content_block_start","index":idx,"content_block":{"type":"thinking","thinking":""}}),
                    ));
                    out.push(anth_frame(
                        "content_block_delta",
                        &json!({"type":"content_block_delta","index":idx,"delta":{"type":"thinking_delta","thinking":chunk.text}}),
                    ));
                    out.push(anth_frame(
                        "content_block_stop",
                        &json!({"type":"content_block_stop","index":idx}),
                    ));
                }
                "text" => {
                    out.push(anth_frame(
                        "content_block_start",
                        &json!({"type":"content_block_start","index":idx,"content_block":{"type":"text","text":""}}),
                    ));
                    out.push(anth_frame(
                        "content_block_delta",
                        &json!({"type":"content_block_delta","index":idx,"delta":{"type":"text_delta","text":chunk.text}}),
                    ));
                    out.push(anth_frame(
                        "content_block_stop",
                        &json!({"type":"content_block_stop","index":idx}),
                    ));
                }
                _ => {}
            }
        }
    }
    fn finalize_blocks(&mut self, out: &mut Vec<String>) {
        self.stop_thinking(out);
        self.stop_text(out);
        if self.blocks_stopped {
            return;
        }
        if self.open_tool_call_index != -1 {
            let idx = self.open_tool_call_index;
            self.finalize_single_tool_call(idx, out);
        }
        let mut indexes: Vec<i64> = self.tool_accums.keys().copied().collect();
        indexes.sort_unstable();
        for index in indexes {
            let started = self
                .tool_accums
                .get(&index)
                .map(|a| a.start_emitted)
                .unwrap_or(false);
            if started {
                continue;
            }
            self.finalize_single_tool_call(index, out);
        }
        self.blocks_stopped = true;
        self.emit_buffered_interleaved(out);
    }
    fn emit_message_delta(&mut self, out: &mut Vec<String>) {
        if self.message_delta_sent {
            return;
        }
        let reason = map_finish(&self.terminal_finish_reason());
        let mut usage = Map::new();
        usage.insert("input_tokens".into(), json!(self.usage_input));
        usage.insert("output_tokens".into(), json!(self.usage_output));
        if self.usage_cached > 0 {
            usage.insert("cache_read_input_tokens".into(), json!(self.usage_cached));
        }
        if self.usage_cache_write > 0 {
            usage.insert(
                "cache_creation_input_tokens".into(),
                json!(self.usage_cache_write),
            );
        }
        out.push(anth_frame(
            "message_delta",
            &json!({
                "type":"message_delta",
                "delta":{"stop_reason":reason,"stop_sequence":null},
                "usage":Value::Object(usage)
            }),
        ));
        self.message_delta_sent = true;
    }
    fn emit_message_stop_if_needed(&mut self, out: &mut Vec<String>) {
        if self.message_stop_sent {
            return;
        }
        out.push(anth_frame("message_stop", &json!({"type":"message_stop"})));
        self.message_stop_sent = true;
    }
    fn done(&mut self, out: &mut Vec<String>) {
        self.finalize_blocks(out);
        if !self.message_delta_sent {
            self.emit_message_delta(out);
        }
        self.emit_message_stop_if_needed(out);
    }

    pub fn process_line(&mut self, model: &str, line: &str) -> Vec<String> {
        let mut out = vec![];
        let raw_line = line.trim();
        if !raw_line.starts_with("data:") {
            return out;
        }
        let mut raw = raw_line[5..].trim();
        if raw.is_empty() {
            return out;
        }
        if raw == "[DONE]" {
            self.done(&mut out);
            return out;
        }
        if !self.stream_resolved {
            self.stream_requested = true;
            self.stream_resolved = true;
        }
        let Ok(root) = serde_json::from_str::<Value>(raw) else {
            return out;
        };
        raw = "";
        let _ = raw;
        self.process_chunk(model, &root, &mut out);
        out
    }

    pub fn finish_eof(&mut self) -> Vec<String> {
        let mut out = vec![];
        if self.message_stop_sent {
            return out;
        }
        if !self.finish_reason.is_empty() || self.message_delta_sent || self.saw_tool_call {
            self.done(&mut out);
        }
        out
    }

    pub fn is_done(&self) -> bool {
        self.message_stop_sent
    }

    fn process_chunk(&mut self, model: &str, root: &Value, out: &mut Vec<String>) {
        if self.message_id.is_empty() {
            self.message_id = str_of(root, "id");
        }
        if self.model.is_empty() {
            self.model = if !model.is_empty() {
                model.to_owned()
            } else {
                str_of(root, "model")
            };
        }
        if self.created_at == 0 {
            self.created_at = root.get("created").and_then(Value::as_i64).unwrap_or(0);
        }
        if let Some(choice) = root.get("choices").and_then(|c| c.get(0)) {
            if let Some(delta) = choice.get("delta") {
                if !self.message_started {
                    out.push(anth_frame(
                        "message_start",
                        &json!({
                            "type":"message_start",
                            "message":{
                                "id":self.message_id,
                                "type":"message",
                                "role":"assistant",
                                "model":self.model,
                                "content":[],
                                "stop_reason":null,
                                "stop_sequence":null,
                                "usage":{"input_tokens":0,"output_tokens":0}
                            }
                        }),
                    ));
                    self.message_started = true;
                }
                for reasoning in collect_reasoning(delta) {
                    if reasoning.is_empty() {
                        continue;
                    }
                    if self.open_tool_call_index != -1 {
                        if let Some(last) = self.interleaved.last_mut() {
                            if last.kind == "thinking" {
                                last.text.push_str(&reasoning);
                                continue;
                            }
                        }
                        self.interleaved.push(Interleaved {
                            kind: "thinking".into(),
                            text: reasoning,
                        });
                    } else {
                        self.stop_text(out);
                        if !self.thinking_started {
                            if self.thinking_block_index == -1 {
                                self.thinking_block_index = self.next_block_index;
                                self.next_block_index += 1;
                            }
                            out.push(anth_frame(
                                "content_block_start",
                                &json!({"type":"content_block_start","index":self.thinking_block_index,"content_block":{"type":"thinking","thinking":""}}),
                            ));
                            self.thinking_started = true;
                        }
                        out.push(anth_frame(
                            "content_block_delta",
                            &json!({"type":"content_block_delta","index":self.thinking_block_index,"delta":{"type":"thinking_delta","thinking":reasoning}}),
                        ));
                    }
                }
                if let Some(content) = delta.get("content").and_then(Value::as_str) {
                    if !content.is_empty() {
                        if self.open_tool_call_index != -1 {
                            if let Some(last) = self.interleaved.last_mut() {
                                if last.kind == "text" {
                                    last.text.push_str(content);
                                } else {
                                    self.interleaved.push(Interleaved {
                                        kind: "text".into(),
                                        text: content.to_owned(),
                                    });
                                }
                            } else {
                                self.interleaved.push(Interleaved {
                                    kind: "text".into(),
                                    text: content.to_owned(),
                                });
                            }
                            self.content_accumulator.push_str(content);
                        } else {
                            if !self.text_started {
                                self.stop_thinking(out);
                                if self.text_block_index == -1 {
                                    self.text_block_index = self.next_block_index;
                                    self.next_block_index += 1;
                                }
                                out.push(anth_frame(
                                    "content_block_start",
                                    &json!({"type":"content_block_start","index":self.text_block_index,"content_block":{"type":"text","text":""}}),
                                ));
                                self.text_started = true;
                            }
                            out.push(anth_frame(
                                "content_block_delta",
                                &json!({"type":"content_block_delta","index":self.text_block_index,"delta":{"type":"text_delta","text":content}}),
                            ));
                            self.content_accumulator.push_str(content);
                        }
                    }
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                    for (pos, tc) in tcs.iter().enumerate() {
                        let incoming_id = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let mut index = tc.get("index").and_then(Value::as_i64).unwrap_or(0);
                        if tc.get("index").is_none() {
                            index = pos as i64;
                            if let Some(mapped) = self.omitted_indexes.get(&pos) {
                                index = *mapped;
                            }
                            if let Some(existing) = self.tool_accums.get(&index) {
                                if !incoming_id.is_empty()
                                    && !existing.id.is_empty()
                                    && existing.id != incoming_id
                                {
                                    let mut next = index + 1;
                                    for k in self.tool_accums.keys() {
                                        if *k >= next {
                                            next = *k + 1;
                                        }
                                    }
                                    index = next;
                                    self.omitted_indexes.insert(pos, index);
                                }
                            }
                        }
                        self.tool_accums.entry(index).or_default();
                        let incoming_name = tc
                            .get("function")
                            .map(|f| str_of(f, "name"))
                            .unwrap_or_default();
                        let incoming_args = tc
                            .get("function")
                            .and_then(|f| f.get("arguments"))
                            .map(|a| match a {
                                Value::String(s) => s.clone(),
                                Value::Null => String::new(),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        let acc = self.tool_accums.get_mut(&index).unwrap();
                        if !incoming_id.is_empty() && !acc.start_emitted {
                            acc.id = incoming_id;
                        }
                        if tc.get("function").is_some() {
                            if !acc.start_emitted && !incoming_name.is_empty() {
                                acc.name = map_tool_name(&self.tool_name_map, &incoming_name);
                            }
                            if !incoming_args.is_empty() {
                                acc.arguments.push_str(&incoming_args);
                            }
                        }
                        let (ready, already) = {
                            let a = self.tool_accums.get(&index).unwrap();
                            (!a.start_emitted && !a.name.is_empty() && !a.id.is_empty(), a.start_emitted)
                        };
                        if ready && !already && !self.blocks_stopped && self.open_tool_call_index == -1 {
                            self.emit_tool_use_start(index, out);
                        }
                    }
                }
            }
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                if !fr.is_empty() {
                    match fr {
                        "length" => self.finish_reason = "length".into(),
                        "content_filter" => self.finish_reason = "content_filter".into(),
                        _ if self.saw_tool_call => {
                            self.finish_reason = if self.has_valid_tool_call_arguments() {
                                "tool_calls".into()
                            } else {
                                "length".into()
                            };
                        }
                        "tool_calls" => self.finish_reason = "stop".into(),
                        other => self.finish_reason = other.to_owned(),
                    }
                    self.finalize_blocks(out);
                }
            }
        }
        let usage = root.get("usage").filter(|u| !u.is_null());
        if let Some(u) = usage {
            let (i, o, c, w) = extract_openai_usage(root);
            let _ = u;
            self.usage_input = i;
            self.usage_output = o;
            self.usage_cached = c;
            self.usage_cache_write = w;
        }
        let is_trailing_usage_chunk = usage.is_some()
            && root
                .get("choices")
                .and_then(|c| c.get(0))
                .is_none()
            && (!self.finish_reason.is_empty()
                || self.saw_tool_call
                || self.text_started
                || self.thinking_started
                || !self.content_accumulator.is_empty()
                || !self.interleaved.is_empty());
        if !self.message_delta_sent && is_trailing_usage_chunk {
            self.finalize_blocks(out);
            self.emit_message_delta(out);
            self.emit_message_stop_if_needed(out);
        }
    }
}

fn tool_use_block(id: &str, name: &str, args: &str) -> Value {
    let fixed = fix_json(args);
    let input = if !fixed.is_empty() {
        serde_json::from_str::<Value>(&fixed)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    json!({
        "type":"tool_use",
        "id":sanitize_claude_tool_id(id),
        "name":name,
        "input":input
    })
}

pub fn claude_non_stream(
    original: &Value,
    root: &Value,
) -> Value {
    let tool_name_map = tool_name_map_from_claude(original);
    let mut out = Map::new();
    out.insert("id".into(), json!(str_of(root, "id")));
    out.insert("type".into(), json!("message"));
    out.insert("role".into(), json!("assistant"));
    let model = str_of(original, "model");
    out.insert(
        "model".into(),
        json!(if model.is_empty() {
            str_of(root, "model")
        } else {
            model
        }),
    );
    out.insert("content".into(), json!([]));
    out.insert("stop_reason".into(), Value::Null);
    out.insert("stop_sequence".into(), Value::Null);
    out.insert(
        "usage".into(),
        json!({"input_tokens":0,"output_tokens":0}),
    );
    let mut has_tool_call = false;
    let mut finish_reason = String::new();
    let mut blocks: Vec<Value> = vec![];
    if let Some(choice) = root.get("choices").and_then(|c| c.get(0)) {
        finish_reason = str_of(choice, "finish_reason");
        if let Some(message) = choice.get("message") {
            for reasoning in collect_reasoning(message) {
                if !reasoning.is_empty() {
                    blocks.push(json!({"type":"thinking","thinking":reasoning}));
                }
            }
            if let Some(content) = message.get("content") {
                if let Value::Array(items) = content {
                    let mut text_buf = String::new();
                    let mut thinking_buf = String::new();
                    fn flush_text(blocks: &mut Vec<Value>, buf: &mut String) {
                        if !buf.is_empty() {
                            blocks.push(json!({"type":"text","text":std::mem::take(buf)}));
                        }
                    }
                    fn flush_thinking(blocks: &mut Vec<Value>, buf: &mut String) {
                        if !buf.is_empty() {
                            blocks.push(json!({"type":"thinking","thinking":std::mem::take(buf)}));
                        }
                    }
                    for item in items {
                        match str_of(item, "type").as_str() {
                            "text" => {
                                flush_thinking(&mut blocks, &mut thinking_buf);
                                text_buf.push_str(&str_of(item, "text"));
                            }
                            "tool_calls" => {
                                flush_thinking(&mut blocks, &mut thinking_buf);
                                flush_text(&mut blocks, &mut text_buf);
                                if let Some(tcs) = item.get("tool_calls").and_then(Value::as_array) {
                                    for tc in tcs {
                                        has_tool_call = true;
                                        let id = str_of(tc, "id");
                                        let name = map_tool_name(
                                            &tool_name_map,
                                            &str_of(tc.get("function").unwrap_or(&Value::Null), "name"),
                                        );
                                        let args = str_of(
                                            tc.get("function").unwrap_or(&Value::Null),
                                            "arguments",
                                        );
                                        blocks.push(tool_use_block(&id, &name, &args));
                                    }
                                }
                            }
                            "reasoning" => {
                                flush_text(&mut blocks, &mut text_buf);
                                if let Some(t) = item.get("text") {
                                    if t.is_string() {
                                        thinking_buf.push_str(t.as_str().unwrap_or(""));
                                    }
                                }
                            }
                            _ => {
                                flush_thinking(&mut blocks, &mut thinking_buf);
                                flush_text(&mut blocks, &mut text_buf);
                            }
                        }
                    }
                    flush_thinking(&mut blocks, &mut thinking_buf);
                    flush_text(&mut blocks, &mut text_buf);
                } else if let Some(s) = content.as_str() {
                    if !s.is_empty() {
                        blocks.push(json!({"type":"text","text":s}));
                    }
                }
            }
            if let Some(tcs) = message.get("tool_calls").and_then(Value::as_array) {
                for tc in tcs {
                    has_tool_call = true;
                    let id = str_of(tc, "id");
                    let name = map_tool_name(
                        &tool_name_map,
                        &str_of(tc.get("function").unwrap_or(&Value::Null), "name"),
                    );
                    let args = str_of(
                        tc.get("function").unwrap_or(&Value::Null),
                        "arguments",
                    );
                    blocks.push(tool_use_block(&id, &name, &args));
                }
            }
        }
    }
    if !blocks.is_empty() {
        out.insert("content".into(), Value::Array(blocks));
    }
    if root.get("usage").is_some_and(|u| !u.is_null()) {
        let (i, o, c, w) = extract_openai_usage(root);
        let mut usage = Map::new();
        usage.insert("input_tokens".into(), json!(i));
        usage.insert("output_tokens".into(), json!(o));
        if c > 0 {
            usage.insert("cache_read_input_tokens".into(), json!(c));
        }
        if w > 0 {
            usage.insert("cache_creation_input_tokens".into(), json!(w));
        }
        out.insert("usage".into(), Value::Object(usage));
    }
    out.insert(
        "stop_reason".into(),
        json!(map_nonstream_finish(&finish_reason, has_tool_call)),
    );
    Value::Object(out)
}
