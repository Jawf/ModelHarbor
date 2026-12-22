use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Chat,
    Responses,
    Messages,
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn request(mode: Mode, v: Value) -> Result<(Value, bool)> {
    match mode {
        Mode::Chat => {
            if !v["messages"].is_array() || v.get("stream").is_some_and(|x| !x.is_boolean()) {
                return Err(Error(400, "请检查 messages 和 stream"));
            }
            let stream = v["stream"].as_bool().unwrap_or(false);
            Ok((v, stream))
        }
        Mode::Responses => responses_request(&v),
        Mode::Messages => messages_request(&v),
    }
}

fn stream_flag(v: &Value) -> Result<bool> {
    if v.get("stream").is_some_and(|x| !x.is_boolean()) {
        return Err(Error(400, "请检查 stream"));
    }
    Ok(v["stream"].as_bool().unwrap_or(false))
}

fn responses_request(v: &Value) -> Result<(Value, bool)> {
    let stream = stream_flag(v)?;
    if v.get("previous_response_id")
        .is_some_and(|x| !x.is_null())
    {
        return Err(Error(400, "暂不支持 previous_response_id"));
    }
    if v.get("conversation").is_some_and(|x| !x.is_null()) {
        return Err(Error(400, "暂不支持 conversation"));
    }
    let input = v.get("input").ok_or(Error(400, "请检查 input"))?;
    let mut messages = vec![];
    if let Some(instructions) = v.get("instructions").filter(|x| !x.is_null()) {
        let text = instructions
            .as_str()
            .ok_or(Error(400, "请检查 instructions"))?;
        if !text.is_empty() {
            messages.push(json!({"role": "system", "content": text}));
        }
    }
    let mut converted = 0usize;
    match input {
        Value::String(text) => {
            messages.push(json!({"role": "user", "content": text}));
            converted += 1;
        }
        Value::Array(items) => {
            for item in items {
                let obj = item.as_object().ok_or(Error(400, "请检查 input 项"))?;
                let kind = obj
                    .get("type")
                    .and_then(Value::as_str)
                    .or_else(|| obj.get("role").map(|_| "message"))
                    .ok_or(Error(400, "请检查 input 项类型"))?;
                match kind {
                    "message" => {
                        let role = obj
                            .get("role")
                            .and_then(Value::as_str)
                            .ok_or(Error(400, "消息需要 role"))?;
                        let role = match role {
                            "user" | "assistant" | "system" | "developer" => {
                                if role == "developer" { "system" } else { role }
                            }
                            _ => return Err(Error(400, "不支持的消息角色")),
                        };
                        let content = responses_content(obj.get("content"))?;
                        messages.push(json!({"role": role, "content": content}));
                        converted += 1;
                    }
                    "function_call" => {
                        let call_id = obj
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .ok_or(Error(400, "function_call 需要 call_id"))?;
                        let name = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .ok_or(Error(400, "function_call 需要 name"))?;
                        let arguments = match obj.get("arguments") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Null) | None => String::new(),
                            Some(v) => v.to_string(),
                        };
                        let call = json!({
                            "id": call_id,
                            "type": "function",
                            "function": {"name": name, "arguments": arguments}
                        });
                        push_assistant_call(&mut messages, call);
                        converted += 1;
                    }
                    "function_call_output" => {
                        let call_id = obj
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .ok_or(Error(400, "function_call_output 需要 call_id"))?;
                        let content = match obj.get("output") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Null) | None => String::new(),
                            Some(v) => v.to_string(),
                        };
                        let mut msg = json!({
                            "role": "tool",
                            "tool_call_id": call_id,
                            "content": content
                        });
                        if let Some(name) = obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            msg["name"] = json!(name);
                        }
                        messages.push(msg);
                        converted += 1;
                    }
                    "reasoning" => {}
                    "item_reference" => return Err(Error(400, "暂不支持 item_reference")),
                    _ => return Err(Error(400, "不支持的输入项类型")),
                }
            }
        }
        _ => return Err(Error(400, "请检查 input")),
    }
    if converted == 0 {
        return Err(Error(400, "请检查 input"));
    }
    let mut chat = serde_json::Map::new();
    chat.insert("messages".into(), Value::Array(messages));
    chat.insert("stream".into(), json!(stream));
    if stream {
        chat.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if let Some(v) = v.get("max_output_tokens").filter(|x| !x.is_null()) {
        let n = v
            .as_u64()
            .filter(|n| *n > 0 && *n <= i64::MAX as u64)
            .ok_or(Error(400, "请检查 max_output_tokens"))?;
        chat.insert("max_tokens".into(), json!(n));
    }
    if let Some(v) = v.get("temperature").filter(|x| !x.is_null()) {
        let n = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or(Error(400, "请检查 temperature"))?;
        chat.insert("temperature".into(), json!(n));
    }
    if let Some(v) = v.get("top_p").filter(|x| !x.is_null()) {
        let n = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or(Error(400, "请检查 top_p"))?;
        chat.insert("top_p".into(), json!(n));
    }
    if let Some(v) = v.get("parallel_tool_calls").filter(|x| !x.is_null()) {
        let b = v.as_bool().ok_or(Error(400, "请检查 parallel_tool_calls"))?;
        chat.insert("parallel_tool_calls".into(), json!(b));
    }
    if let Some(tools) = v.get("tools").filter(|x| !x.is_null()) {
        let arr = tools.as_array().ok_or(Error(400, "请检查 tools"))?;
        let mut out = vec![];
        for tool in arr {
            let obj = tool.as_object().ok_or(Error(400, "请检查 tools"))?;
            let kind = obj.get("type").and_then(Value::as_str).unwrap_or("function");
            if kind != "function" {
                return Err(Error(400, "仅支持 function 工具"));
            }
            let (name, description, parameters) = if let Some(func) = obj.get("function") {
                let f = func.as_object().ok_or(Error(400, "请检查 tools"))?;
                (
                    f.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()),
                    f.get("description").and_then(Value::as_str),
                    f.get("parameters").cloned(),
                )
            } else {
                (
                    obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()),
                    obj.get("description").and_then(Value::as_str),
                    obj.get("parameters").cloned(),
                )
            };
            let name = name.ok_or(Error(400, "function 工具需要 name"))?;
            let parameters = match parameters {
                Some(Value::Object(_)) => parameters.unwrap(),
                Some(_) => return Err(Error(400, "请检查工具 parameters")),
                None => json!({"type": "object", "properties": {}}),
            };
            let mut function = serde_json::Map::new();
            function.insert("name".into(), json!(name));
            if let Some(d) = description.filter(|s| !s.is_empty()) {
                function.insert("description".into(), json!(d));
            }
            function.insert("parameters".into(), parameters);
            out.push(json!({"type": "function", "function": Value::Object(function)}));
        }
        if !out.is_empty() {
            chat.insert("tools".into(), Value::Array(out));
        }
    }
    if let Some(tc) = v.get("tool_choice").filter(|x| !x.is_null()) {
        let converted = match tc {
            Value::String(s) if matches!(s.as_str(), "auto" | "none" | "required") => json!(s),
            Value::Object(obj) => {
                let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "function" => {
                        let name = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .or_else(|| obj.get("function")?.get("name")?.as_str())
                            .filter(|s| !s.is_empty())
                            .ok_or(Error(400, "请检查 tool_choice"))?;
                        json!({"type": "function", "function": {"name": name}})
                    }
                    "function_choice" => {
                        let name = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .ok_or(Error(400, "请检查 tool_choice"))?;
                        json!({"type": "function", "function": {"name": name}})
                    }
                    _ => return Err(Error(400, "请检查 tool_choice")),
                }
            }
            _ => return Err(Error(400, "请检查 tool_choice")),
        };
        chat.insert("tool_choice".into(), converted);
    }
    Ok((Value::Object(chat), stream))
}

fn responses_content(content: Option<&Value>) -> Result<Value> {
    let content = content.ok_or(Error(400, "消息需要 content"))?;
    match content {
        Value::String(s) => Ok(json!(s)),
        Value::Null => Ok(json!("")),
        Value::Array(parts) => {
            let mut texts = vec![];
            let mut chat_parts = vec![];
            let mut has_image = false;
            for part in parts {
                let obj = part.as_object().ok_or(Error(400, "请检查消息内容"))?;
                let kind = obj
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or(Error(400, "请检查消息内容类型"))?;
                match kind {
                    "input_text" | "output_text" | "text" => {
                        let text = obj
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or(Error(400, "请检查文本内容"))?;
                        texts.push(text.to_owned());
                        chat_parts.push(json!({"type": "text", "text": text}));
                    }
                    "refusal" => {
                        let text = obj
                            .get("refusal")
                            .and_then(Value::as_str)
                            .ok_or(Error(400, "请检查文本内容"))?;
                        texts.push(text.to_owned());
                        chat_parts.push(json!({"type": "text", "text": text}));
                    }
                    "input_image" => {
                        let mut image = serde_json::Map::new();
                        match obj.get("image_url") {
                            Some(Value::String(url)) if !url.is_empty() => {
                                image.insert("url".into(), json!(url));
                            }
                            Some(Value::Object(m)) => {
                                let url = m
                                    .get("url")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .ok_or(Error(400, "请检查图片地址"))?;
                                image.insert("url".into(), json!(url));
                                if let Some(detail) = m.get("detail").and_then(Value::as_str) {
                                    image.insert("detail".into(), json!(detail));
                                }
                            }
                            _ => return Err(Error(400, "请检查图片地址")),
                        }
                        if let Some(detail) = obj.get("detail").and_then(Value::as_str) {
                            image.insert("detail".into(), json!(detail));
                        }
                        has_image = true;
                        chat_parts.push(json!({
                            "type": "image_url",
                            "image_url": Value::Object(image)
                        }));
                    }
                    _ => return Err(Error(400, "不支持的输入内容类型")),
                }
            }
            if has_image {
                Ok(Value::Array(chat_parts))
            } else if texts.is_empty() {
                Ok(json!(""))
            } else {
                Ok(json!(texts.join("\n")))
            }
        }
        _ => Err(Error(400, "请检查消息内容")),
    }
}

fn push_assistant_call(messages: &mut Vec<Value>, call: Value) {
    if let Some(last) = messages.last_mut().filter(|m| m["role"] == "assistant") {
        if !last["tool_calls"].is_array() {
            last["tool_calls"] = json!([]);
        }
        if let Some(arr) = last["tool_calls"].as_array_mut() {
            arr.push(call);
        }
        if last.get("content").is_none() {
            last["content"] = Value::Null;
        }
        return;
    }
    messages.push(json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [call]
    }));
}

fn messages_request(v: &Value) -> Result<(Value, bool)> {
    let stream = stream_flag(v)?;
    let input = v
        .get("messages")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or(Error(400, "请检查 messages"))?;
    let mut messages = vec![];
    if let Some(system) = v.get("system").filter(|x| !x.is_null()) {
        let text = match system {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => {
                let mut texts = vec![];
                for block in blocks {
                    let obj = block.as_object().ok_or(Error(400, "请检查 system"))?;
                    if obj.get("type").and_then(Value::as_str) != Some("text") {
                        return Err(Error(400, "system 仅支持文本块"));
                    }
                    let text = obj
                        .get("text")
                        .and_then(Value::as_str)
                        .ok_or(Error(400, "请检查 system"))?;
                    texts.push(text.to_owned());
                }
                texts.join("\n\n")
            }
            _ => return Err(Error(400, "请检查 system")),
        };
        if !text.is_empty() {
            messages.push(json!({"role": "system", "content": text}));
        }
    }
    for message in input {
        let obj = message.as_object().ok_or(Error(400, "请检查消息"))?;
        let role = obj
            .get("role")
            .and_then(Value::as_str)
            .ok_or(Error(400, "消息需要 role"))?;
        if !matches!(role, "user" | "assistant") {
            return Err(Error(400, "不支持的消息角色"));
        }
        let content = obj.get("content").ok_or(Error(400, "消息需要 content"))?;
        match content {
            Value::String(text) => {
                messages.push(json!({"role": role, "content": text}));
            }
            Value::Array(blocks) => {
                let mut texts = vec![];
                let mut chat_parts = vec![];
                let mut has_image = false;
                let mut tool_calls = vec![];
                let mut tool_msgs = vec![];
                for block in blocks {
                    let b = block.as_object().ok_or(Error(400, "请检查消息内容"))?;
                    let kind = b
                        .get("type")
                        .and_then(Value::as_str)
                        .ok_or(Error(400, "请检查消息内容类型"))?;
                    match kind {
                        "text" => {
                            let text = b
                                .get("text")
                                .and_then(Value::as_str)
                                .ok_or(Error(400, "请检查文本内容"))?;
                            texts.push(text.to_owned());
                            chat_parts.push(json!({"type": "text", "text": text}));
                        }
                        "image" => {
                            if role != "user" {
                                return Err(Error(400, "图片块只能位于 user 消息"));
                            }
                            let url = anthropic_image(block)?;
                            has_image = true;
                            chat_parts.push(json!({
                                "type": "image_url",
                                "image_url": {"url": url}
                            }));
                        }
                        "tool_use" => {
                            if role != "assistant" {
                                return Err(Error(400, "tool_use 只能位于 assistant 消息"));
                            }
                            let id = b
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .ok_or(Error(400, "tool_use 需要 id"))?;
                            let name = b
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .ok_or(Error(400, "tool_use 需要 name"))?;
                            let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
                            let arguments = if input.is_string() {
                                input.as_str().unwrap().to_owned()
                            } else if input.is_null() {
                                "{}".to_owned()
                            } else {
                                input.to_string()
                            };
                            tool_calls.push(json!({
                                "id": id,
                                "type": "function",
                                "function": {"name": name, "arguments": arguments}
                            }));
                        }
                        "tool_result" => {
                            if role != "user" {
                                return Err(Error(400, "tool_result 只能位于 user 消息"));
                            }
                            let tool_use_id = b
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .ok_or(Error(400, "tool_result 需要 tool_use_id"))?;
                            let text = tool_result_text(block)?;
                            tool_msgs.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_use_id,
                                "content": text
                            }));
                        }
                        "thinking" | "redacted_thinking" => {}
                        _ => return Err(Error(400, "不支持的内容块类型")),
                    }
                }
                if role == "user" {
                    let had_tools = !tool_msgs.is_empty();
                    messages.extend(tool_msgs);
                    if !chat_parts.is_empty() {
                        let content = if has_image {
                            Value::Array(chat_parts)
                        } else {
                            json!(texts.join("\n"))
                        };
                        messages.push(json!({"role": "user", "content": content}));
                    } else if !had_tools {
                        messages.push(json!({"role": "user", "content": ""}));
                    }
                } else if !tool_calls.is_empty() {
                    let content = if texts.is_empty() {
                        Value::Null
                    } else {
                        json!(texts.join("\n"))
                    };
                    messages.push(json!({
                        "role": "assistant",
                        "content": content,
                        "tool_calls": tool_calls
                    }));
                } else if !texts.is_empty() {
                    messages.push(json!({"role": "assistant", "content": texts.join("\n")}));
                }
            }
            Value::Null => {
                messages.push(json!({"role": role, "content": ""}));
            }
            _ => return Err(Error(400, "请检查消息内容")),
        }
    }
    if !messages.iter().any(|m| m["role"] != "system") {
        return Err(Error(400, "请检查 messages"));
    }
    let mut chat = serde_json::Map::new();
    chat.insert("messages".into(), Value::Array(messages));
    chat.insert("stream".into(), json!(stream));
    if stream {
        chat.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if let Some(v) = v.get("max_tokens").filter(|x| !x.is_null()) {
        let n = v
            .as_u64()
            .filter(|n| *n > 0 && *n <= i64::MAX as u64)
            .ok_or(Error(400, "请检查 max_tokens"))?;
        chat.insert("max_tokens".into(), json!(n));
    }
    if let Some(v) = v.get("temperature").filter(|x| !x.is_null()) {
        let n = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or(Error(400, "请检查 temperature"))?;
        chat.insert("temperature".into(), json!(n));
    }
    if let Some(v) = v.get("top_p").filter(|x| !x.is_null()) {
        let n = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or(Error(400, "请检查 top_p"))?;
        chat.insert("top_p".into(), json!(n));
    }
    if let Some(v) = v.get("stop_sequences").filter(|x| !x.is_null()) {
        let arr = v.as_array().ok_or(Error(400, "请检查 stop_sequences"))?;
        let mut stops = vec![];
        for s in arr {
            let s = s
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "请检查 stop_sequences"))?;
            stops.push(json!(s));
        }
        if !stops.is_empty() {
            chat.insert("stop".into(), Value::Array(stops));
        }
    }
    if let Some(tools) = v.get("tools").filter(|x| !x.is_null()) {
        let arr = tools.as_array().ok_or(Error(400, "请检查 tools"))?;
        let mut out = vec![];
        for tool in arr {
            let obj = tool.as_object().ok_or(Error(400, "请检查 tools"))?;
            let kind = obj.get("type").and_then(Value::as_str);
            if kind.is_some_and(|k| k != "custom") && !obj.contains_key("input_schema") {
                return Err(Error(400, "仅支持自定义工具"));
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "工具需要 name"))?;
            let parameters = obj
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            if !parameters.is_object() {
                return Err(Error(400, "请检查 input_schema"));
            }
            let mut function = serde_json::Map::new();
            function.insert("name".into(), json!(name));
            if let Some(desc) = obj
                .get("description")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                function.insert("description".into(), json!(desc));
            }
            function.insert("parameters".into(), parameters);
            out.push(json!({"type": "function", "function": Value::Object(function)}));
        }
        if !out.is_empty() {
            chat.insert("tools".into(), Value::Array(out));
        }
    }
    if let Some(tc) = v.get("tool_choice").filter(|x| !x.is_null()) {
        let converted = match tc {
            Value::Object(obj) => match obj.get("type").and_then(Value::as_str) {
                Some("auto") => json!("auto"),
                Some("any") => json!("required"),
                Some("none") => json!("none"),
                Some("tool") => {
                    let name = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or(Error(400, "请检查 tool_choice"))?;
                    json!({"type": "function", "function": {"name": name}})
                }
                _ => return Err(Error(400, "请检查 tool_choice")),
            },
            Value::String(s) if matches!(s.as_str(), "auto" | "none" | "required") => json!(s),
            _ => return Err(Error(400, "请检查 tool_choice")),
        };
        chat.insert("tool_choice".into(), converted);
    }
    Ok((Value::Object(chat), stream))
}

fn anthropic_image(block: &Value) -> Result<String> {
    let source = block
        .get("source")
        .and_then(Value::as_object)
        .ok_or(Error(400, "请检查图片块"))?;
    match source.get("type").and_then(Value::as_str) {
        Some("base64") => {
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "图片缺少 media_type"))?;
            let data = source
                .get("data")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "图片缺少 data"))?;
            Ok(format!("data:{media_type};base64,{data}"))
        }
        Some("url") => {
            let url = source
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "图片缺少 url"))?;
            Ok(url.to_owned())
        }
        _ => Err(Error(400, "不支持的图片来源")),
    }
}

fn tool_result_text(block: &Value) -> Result<String> {
    match block.get("content") {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(blocks)) => {
            let mut texts = vec![];
            for b in blocks {
                let obj = b.as_object().ok_or(Error(400, "请检查 tool_result 内容"))?;
                if obj.get("type").and_then(Value::as_str) != Some("text") {
                    return Err(Error(400, "tool_result 仅支持文本内容"));
                }
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or(Error(400, "请检查 tool_result 内容"))?;
                texts.push(text.to_owned());
            }
            Ok(texts.join("\n"))
        }
        Some(Value::Null) | None => Ok(String::new()),
        _ => Err(Error(400, "请检查 tool_result 内容")),
    }
}

#[derive(Default, Clone)]
pub struct Usage {
    pub input: i64,
    pub output: i64,
    pub cached: Option<i64>,
    pub reasoning: Option<i64>,
    pub total: Option<i64>,
}

impl Usage {
    pub fn from_chat(u: &Value) -> Option<Self> {
        if !u.is_object() {
            return None;
        }
        let field = |k: &str| u[k].as_i64().filter(|n| *n >= 0);
        if [
            "prompt_tokens",
            "input_tokens",
            "completion_tokens",
            "output_tokens",
            "total_tokens",
        ]
        .iter()
        .all(|k| field(k).is_none())
        {
            return None;
        }
        let input = field("prompt_tokens")
            .or_else(|| field("input_tokens"))
            .unwrap_or(0);
        let output = field("completion_tokens")
            .or_else(|| field("output_tokens"))
            .unwrap_or(0);
        let cached = field("cached_tokens")
            .or_else(|| u["prompt_tokens_details"]["cached_tokens"].as_i64().filter(|n| *n >= 0))
            .or_else(|| field("cache_read_input_tokens"));
        let reasoning = u["completion_tokens_details"]["reasoning_tokens"]
            .as_i64()
            .filter(|n| *n >= 0);
        let total = field("total_tokens").or_else(|| input.checked_add(output));
        Some(Usage {
            input,
            output,
            cached,
            reasoning,
            total,
        })
    }
}

#[derive(Default, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

fn call_id(call: &ToolCall, index: usize) -> String {
    if call.id.is_empty() {
        format!("call_{}", index + 1)
    } else {
        call.id.clone()
    }
}

fn tool_call_from(v: &Value, index: usize) -> ToolCall {
    let id = v["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned();
    let name = v["function"]["name"]
        .as_str()
        .or_else(|| v["name"].as_str())
        .unwrap_or("")
        .to_owned();
    let arguments = match v.get("function").and_then(|f| f.get("arguments")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let _ = index;
    ToolCall {
        id,
        name,
        arguments,
    }
}

#[derive(Default, Clone)]
pub struct Accum {
    pub text: String,
    pub tools: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Option<Usage>,
    announced: Vec<bool>,
}

pub struct ToolDelta {
    pub index: usize,
    pub started: bool,
    pub args: String,
}

#[derive(Default)]
pub struct Delta {
    pub text: String,
    pub tools: Vec<ToolDelta>,
}

impl Accum {
    pub fn from_chat(v: &Value) -> Self {
        let mut acc = Accum::default();
        if let Some(choice) = v["choices"].as_array().and_then(|a| a.first()) {
            let msg = &choice["message"];
            if let Some(text) = msg["content"].as_str() {
                acc.text = text.to_owned();
            }
            if let Some(calls) = msg["tool_calls"].as_array() {
                for (i, c) in calls.iter().enumerate() {
                    acc.tools.push(tool_call_from(c, i));
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                acc.finish_reason = Some(reason.to_owned());
            }
        }
        if v["usage"].is_object() {
            acc.usage = Usage::from_chat(&v["usage"]);
        }
        acc
    }

    pub fn push_chunk(&mut self, v: &Value) -> Delta {
        let mut out = Delta::default();
        if let Some(choice) = v["choices"].as_array().and_then(|a| a.first()) {
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.finish_reason = Some(reason.to_owned());
            }
            let delta = &choice["delta"];
            if let Some(content) = delta["content"].as_str().filter(|s| !s.is_empty()) {
                out.text.push_str(content);
                self.text.push_str(content);
            }
            if let Some(calls) = delta["tool_calls"].as_array() {
                for (pos, c) in calls.iter().enumerate() {
                    let idx = c["index"].as_u64().map(|n| n as usize).unwrap_or(pos);
                    while self.tools.len() <= idx {
                        self.tools.push(ToolCall::default());
                        self.announced.push(false);
                    }
                    let was_announced = self.announced[idx];
                    let call = &mut self.tools[idx];
                    if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                        call.id = id.to_owned();
                    }
                    if let Some(name) = c["function"]["name"].as_str().filter(|s| !s.is_empty()) {
                        if call.name.is_empty() {
                            call.name = name.to_owned();
                        } else if name != call.name && !call.name.ends_with(name) {
                            call.name.push_str(name);
                        }
                    }
                    let mut fragment = String::new();
                    match c.get("function").and_then(|f| f.get("arguments")) {
                        Some(Value::String(s)) if !s.is_empty() => {
                            call.arguments.push_str(s);
                            fragment.push_str(s);
                        }
                        Some(v @ (Value::Object(_) | Value::Array(_))) => {
                            let s = v.to_string();
                            call.arguments.push_str(&s);
                            fragment.push_str(&s);
                        }
                        _ => {}
                    }
                    let started = !was_announced && !call.name.is_empty();
                    if started {
                        self.announced[idx] = true;
                    }
                    let args = if started {
                        call.arguments.clone()
                    } else if was_announced {
                        fragment
                    } else {
                        String::new()
                    };
                    out.tools.push(ToolDelta {
                        index: idx,
                        started,
                        args,
                    });
                }
            }
        }
        if v["usage"].is_object() {
            self.usage = Usage::from_chat(&v["usage"]);
        }
        out
    }
}

fn stop_reason(acc: &Accum) -> &'static str {
    match acc.finish_reason.as_deref() {
        Some("length") => "max_tokens",
        Some("tool_calls") | Some("function_call") => "tool_use",
        _ if !acc.tools.is_empty() => "tool_use",
        _ => "end_turn",
    }
}

fn response_status(acc: &Accum) -> (&'static str, Option<Value>) {
    match acc.finish_reason.as_deref() {
        Some("length") => (
            "incomplete",
            Some(json!({"reason": "max_output_tokens"})),
        ),
        Some("content_filter") => ("incomplete", Some(json!({"reason": "content_filter"}))),
        _ => ("completed", None),
    }
}

fn args_object(arguments: &str) -> Value {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn responses_usage(u: &Usage) -> Value {
    json!({
        "input_tokens": u.input,
        "input_tokens_details": {"cached_tokens": u.cached.unwrap_or(0)},
        "output_tokens": u.output,
        "output_tokens_details": {"reasoning_tokens": u.reasoning.unwrap_or(0)},
        "total_tokens": u.total.unwrap_or(u.input + u.output)
    })
}

fn anthropic_usage(u: Option<&Usage>) -> Value {
    let input = u.map(|u| u.input).unwrap_or(0);
    let output = u.map(|u| u.output).unwrap_or(0);
    let mut obj = serde_json::Map::new();
    obj.insert("input_tokens".into(), json!(input));
    obj.insert("output_tokens".into(), json!(output));
    obj.insert("cache_creation_input_tokens".into(), json!(0));
    obj.insert(
        "cache_read_input_tokens".into(),
        json!(u.and_then(|u| u.cached).unwrap_or(0)),
    );
    Value::Object(obj)
}

fn msg_item_id(resp_id: &str) -> String {
    format!("msg_{}", resp_id.strip_prefix("resp_").unwrap_or(resp_id))
}

fn fc_item_id(index: usize, cid: &str) -> String {
    format!("fc_{}_{}", index + 1, cid)
}

fn response_output(acc: &Accum, id: &str) -> Vec<Value> {
    let mut output = vec![];
    if !acc.text.is_empty() {
        output.push(json!({
            "id": msg_item_id(id),
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": acc.text, "annotations": []}]
        }));
    }
    for (i, call) in acc.tools.iter().enumerate() {
        let cid = call_id(call, i);
        output.push(json!({
            "id": fc_item_id(i, &cid),
            "type": "function_call",
            "status": "completed",
            "call_id": cid,
            "name": call.name,
            "arguments": call.arguments
        }));
    }
    output
}

fn response_object(
    acc: &Accum,
    id: &str,
    model: &str,
    created: i64,
    status: &str,
    output_override: Option<Vec<Value>>,
) -> Value {
    let (_, incomplete) = response_status(acc);
    let output = output_override.unwrap_or_else(|| response_output(acc, id));
    let usage = acc
        .usage
        .as_ref()
        .map(responses_usage)
        .unwrap_or(Value::Null);
    json!({
        "id": id,
        "object": "response",
        "created_at": created,
        "status": status,
        "error": null,
        "incomplete_details": if status == "incomplete" { incomplete.unwrap_or(Value::Null) } else { Value::Null },
        "instructions": null,
        "max_output_tokens": null,
        "model": model,
        "output": output,
        "parallel_tool_calls": true,
        "previous_response_id": null,
        "reasoning": {"effort": null, "summary": null},
        "store": false,
        "temperature": null,
        "text": {"format": {"type": "text"}},
        "tool_choice": "auto",
        "tools": [],
        "top_p": null,
        "truncation": "disabled",
        "usage": usage,
        "metadata": {}
    })
}

pub fn responses_response(acc: &Accum, model: &str, id: &str, created: i64) -> Value {
    let (status, _) = response_status(acc);
    response_object(acc, id, model, created, status, None)
}

pub fn messages_response(acc: &Accum, model: &str, id: &str) -> Value {
    let mut content = vec![];
    if !acc.text.is_empty() {
        content.push(json!({"type": "text", "text": acc.text}));
    }
    for (i, call) in acc.tools.iter().enumerate() {
        let cid = call_id(call, i);
        content.push(json!({
            "type": "tool_use",
            "id": cid,
            "name": call.name,
            "input": args_object(&call.arguments)
        }));
    }
    if content.is_empty() {
        content.push(json!({"type": "text", "text": ""}));
    }
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason(acc),
        "stop_sequence": null,
        "usage": anthropic_usage(acc.usage.as_ref())
    })
}

pub struct ResponsesEncoder {
    id: String,
    model: String,
    created: i64,
    seq: u64,
    next_index: usize,
    text_index: Option<usize>,
    tool_indices: HashMap<usize, usize>,
}

impl ResponsesEncoder {
    pub fn new(id: String, model: String, created: i64) -> Self {
        Self {
            id,
            model,
            created,
            seq: 0,
            next_index: 0,
            text_index: None,
            tool_indices: HashMap::new(),
        }
    }

    fn event(&mut self, kind: &str, mut data: Value) -> String {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.seq);
        self.seq += 1;
        format!("event: {kind}\ndata: {data}\n\n")
    }

    pub fn start_events(&mut self) -> Vec<String> {
        let empty = Accum::default();
        let response =
            response_object(&empty, &self.id, &self.model, self.created, "in_progress", Some(vec![]));
        vec![
            self.event("response.created", json!({"response": response})),
            self.event("response.in_progress", json!({"response": response})),
        ]
    }

    pub fn delta_events(&mut self, acc: &Accum, delta: &Delta) -> Vec<String> {
        let mut events = vec![];
        if !delta.text.is_empty() {
            let item_id = msg_item_id(&self.id);
            let index = match self.text_index {
                Some(i) => i,
                None => {
                    let i = self.next_index;
                    self.next_index += 1;
                    self.text_index = Some(i);
                    events.push(self.event(
                        "response.output_item.added",
                        json!({
                            "output_index": i,
                            "item": {
                                "id": item_id,
                                "type": "message",
                                "status": "in_progress",
                                "role": "assistant",
                                "content": []
                            }
                        }),
                    ));
                    events.push(self.event(
                        "response.content_part.added",
                        json!({
                            "item_id": item_id,
                            "output_index": i,
                            "content_index": 0,
                            "part": {"type": "output_text", "text": "", "annotations": []}
                        }),
                    ));
                    i
                }
            };
            events.push(self.event(
                "response.output_text.delta",
                json!({
                    "item_id": item_id,
                    "output_index": index,
                    "content_index": 0,
                    "delta": delta.text
                }),
            ));
        }
        for td in &delta.tools {
            if td.index >= acc.tools.len() {
                continue;
            }
            let call = &acc.tools[td.index];
            let cid = call_id(call, td.index);
            if td.started && !self.tool_indices.contains_key(&td.index) {
                let output_index = self.next_index;
                self.next_index += 1;
                self.tool_indices.insert(td.index, output_index);
                let item_id = fc_item_id(td.index, &cid);
                events.push(self.event(
                    "response.output_item.added",
                    json!({
                        "output_index": output_index,
                        "item": {
                            "id": item_id,
                            "type": "function_call",
                            "status": "in_progress",
                            "arguments": "",
                            "call_id": cid,
                            "name": call.name
                        }
                    }),
                ));
            }
            if let Some(&output_index) = self.tool_indices.get(&td.index) {
                if !td.args.is_empty() {
                    let item_id = fc_item_id(td.index, &cid);
                    events.push(self.event(
                        "response.function_call_arguments.delta",
                        json!({
                            "item_id": item_id,
                            "output_index": output_index,
                            "delta": td.args
                        }),
                    ));
                }
            }
        }
        events
    }

    pub fn finish_events(&mut self, acc: &Accum) -> Vec<String> {
        let mut events = vec![];
        let mut order = vec![];
        if let Some(index) = self.text_index {
            order.push((index, None));
        }
        for (&tool_index, &output_index) in &self.tool_indices {
            order.push((output_index, Some(tool_index)));
        }
        order.sort_by_key(|(index, _)| *index);
        for (output_index, tool) in order {
            match tool {
                None => {
                    let item_id = msg_item_id(&self.id);
                    let part = json!({"type": "output_text", "text": acc.text, "annotations": []});
                    let item = json!({
                        "id": item_id,
                        "type": "message",
                        "status": "completed",
                        "role": "assistant",
                        "content": [part]
                    });
                    events.push(self.event(
                        "response.output_text.done",
                        json!({
                            "item_id": item_id,
                            "output_index": output_index,
                            "content_index": 0,
                            "text": acc.text
                        }),
                    ));
                    events.push(self.event(
                        "response.content_part.done",
                        json!({
                            "item_id": item_id,
                            "output_index": output_index,
                            "content_index": 0,
                            "part": part
                        }),
                    ));
                    events.push(self.event(
                        "response.output_item.done",
                        json!({"output_index": output_index, "item": item}),
                    ));
                }
                Some(tool_index) => {
                    if tool_index >= acc.tools.len() {
                        continue;
                    }
                    let call = &acc.tools[tool_index];
                    let cid = call_id(call, tool_index);
                    let item_id = fc_item_id(tool_index, &cid);
                    events.push(self.event(
                        "response.function_call_arguments.done",
                        json!({
                            "item_id": item_id,
                            "output_index": output_index,
                            "arguments": call.arguments
                        }),
                    ));
                    events.push(self.event(
                        "response.output_item.done",
                        json!({
                            "output_index": output_index,
                            "item": {
                                "id": item_id,
                                "type": "function_call",
                                "status": "completed",
                                "arguments": call.arguments,
                                "call_id": cid,
                                "name": call.name
                            }
                        }),
                    ));
                }
            }
        }
        let (status, _) = response_status(acc);
        let response = response_object(acc, &self.id, &self.model, self.created, status, None);
        let kind = if status == "incomplete" {
            "response.incomplete"
        } else {
            "response.completed"
        };
        events.push(self.event(kind, json!({"response": response})));
        events
    }

    pub fn error_event(&mut self, message: &str) -> String {
        self.event(
            "error",
            json!({"code": "server_error", "message": message, "param": null}),
        )
    }
}

pub struct AnthropicEncoder {
    id: String,
    model: String,
    next_block: usize,
    text_block: Option<usize>,
    tool_blocks: HashMap<usize, usize>,
}

impl AnthropicEncoder {
    pub fn new(id: String, model: String) -> Self {
        Self {
            id,
            model,
            next_block: 0,
            text_block: None,
            tool_blocks: HashMap::new(),
        }
    }

    fn frame(kind: &str, mut data: Value) -> String {
        data["type"] = json!(kind);
        format!("event: {kind}\ndata: {data}\n\n")
    }

    pub fn start_events(&mut self) -> Vec<String> {
        vec![Self::frame(
            "message_start",
            json!({
                "message": {
                    "id": self.id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 0, "output_tokens": 0}
                }
            }),
        )]
    }

    pub fn delta_events(&mut self, acc: &Accum, delta: &Delta) -> Vec<String> {
        let mut events = vec![];
        if !delta.text.is_empty() {
            let index = match self.text_block {
                Some(i) => i,
                None => {
                    let i = self.next_block;
                    self.next_block += 1;
                    self.text_block = Some(i);
                    events.push(Self::frame(
                        "content_block_start",
                        json!({"index": i, "content_block": {"type": "text", "text": ""}}),
                    ));
                    i
                }
            };
            events.push(Self::frame(
                "content_block_delta",
                json!({
                    "index": index,
                    "delta": {"type": "text_delta", "text": delta.text}
                }),
            ));
        }
        for td in &delta.tools {
            if td.index >= acc.tools.len() {
                continue;
            }
            let call = &acc.tools[td.index];
            let cid = call_id(call, td.index);
            if td.started && !self.tool_blocks.contains_key(&td.index) {
                let index = self.next_block;
                self.next_block += 1;
                self.tool_blocks.insert(td.index, index);
                events.push(Self::frame(
                    "content_block_start",
                    json!({
                        "index": index,
                        "content_block": {
                            "type": "tool_use",
                            "id": cid,
                            "name": call.name,
                            "input": {}
                        }
                    }),
                ));
            }
            if let Some(&index) = self.tool_blocks.get(&td.index) {
                if !td.args.is_empty() {
                    events.push(Self::frame(
                        "content_block_delta",
                        json!({
                            "index": index,
                            "delta": {"type": "input_json_delta", "partial_json": td.args}
                        }),
                    ));
                }
            }
        }
        events
    }

    pub fn finish_events(&mut self, acc: &Accum) -> Vec<String> {
        let mut events = vec![];
        let mut blocks: Vec<usize> = self.tool_blocks.values().copied().collect();
        if let Some(index) = self.text_block {
            blocks.push(index);
        }
        blocks.sort_unstable();
        for index in blocks {
            events.push(Self::frame("content_block_stop", json!({"index": index})));
        }
        let usage = anthropic_usage(acc.usage.as_ref());
        events.push(Self::frame(
            "message_delta",
            json!({
                "delta": {"stop_reason": stop_reason(acc), "stop_sequence": null},
                "usage": usage
            }),
        ));
        events.push(Self::frame("message_stop", json!({})));
        events
    }

    pub fn error_event(&mut self, message: &str) -> String {
        Self::frame(
            "error",
            json!({"error": {"type": "api_error", "message": message}}),
        )
    }
}

#[test]
fn responses_request_conversion() {
    let (chat, stream) = request(
        Mode::Responses,
        json!({
            "model": "m",
            "instructions": "be brief",
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
                {"type": "function_call", "call_id": "c1", "name": "lookup", "arguments": "{\"q\":1}"},
                {"type": "function_call_output", "call_id": "c1", "output": "result"},
                {"type": "message", "role": "assistant", "content": "done"}
            ],
            "stream": true,
            "max_output_tokens": 64,
            "tools": [{"type": "function", "name": "lookup", "description": "find", "parameters": {"type": "object"}}],
            "tool_choice": {"type": "function", "name": "lookup"}
        }),
    )
    .unwrap();
    assert!(stream);
    assert_eq!(chat["stream"], true);
    assert_eq!(chat["stream_options"]["include_usage"], true);
    assert_eq!(chat["max_tokens"], 64);
    assert_eq!(chat["messages"][0], json!({"role": "system", "content": "be brief"}));
    assert_eq!(chat["messages"][1], json!({"role": "user", "content": "hi"}));
    assert_eq!(chat["messages"][2]["role"], "assistant");
    assert_eq!(chat["messages"][2]["tool_calls"][0]["id"], "c1");
    assert_eq!(chat["messages"][2]["tool_calls"][0]["function"]["name"], "lookup");
    assert_eq!(chat["messages"][3], json!({"role": "tool", "tool_call_id": "c1", "content": "result"}));
    assert_eq!(chat["messages"][4], json!({"role": "assistant", "content": "done"}));
    assert_eq!(chat["tools"][0]["function"]["name"], "lookup");
    assert_eq!(chat["tool_choice"]["function"]["name"], "lookup");
    assert!(request(Mode::Responses, json!({"model": "m", "input": "hi", "previous_response_id": "x"})).is_err());

    let (chat, _) = request(
        Mode::Responses,
        json!({"model": "m", "input": "hello"}),
    )
    .unwrap();
    assert_eq!(chat["messages"][0], json!({"role": "user", "content": "hello"}));
    assert!(request(Mode::Responses, json!({"model": "m", "input": []})).is_err());
}

#[test]
fn messages_request_conversion() {
    let (chat, stream) = request(
        Mode::Messages,
        json!({
            "model": "m",
            "system": [{"type": "text", "text": "sys"}],
            "max_tokens": 128,
            "stream": true,
            "stop_sequences": ["STOP"],
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "look"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "abc"}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hmm"},
                    {"type": "tool_use", "id": "t1", "name": "fetch", "input": {"url": "u"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "ok"}]},
                    {"type": "text", "text": "thanks"}
                ]}
            ],
            "tools": [{"name": "fetch", "description": "d", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "any"}
        }),
    )
    .unwrap();
    assert!(stream);
    assert_eq!(chat["stream_options"]["include_usage"], true);
    assert_eq!(chat["max_tokens"], 128);
    assert_eq!(chat["stop"], json!(["STOP"]));
    assert_eq!(chat["messages"][0], json!({"role": "system", "content": "sys"}));
    assert_eq!(chat["messages"][1]["role"], "user");
    assert_eq!(chat["messages"][1]["content"][0]["text"], "look");
    assert_eq!(
        chat["messages"][1]["content"][1]["image_url"]["url"],
        "data:image/png;base64,abc"
    );
    assert_eq!(chat["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"url\":\"u\"}");
    assert_eq!(chat["messages"][3], json!({"role": "tool", "tool_call_id": "t1", "content": "ok"}));
    assert_eq!(chat["messages"][4], json!({"role": "user", "content": "thanks"}));
    assert_eq!(chat["tools"][0]["function"]["name"], "fetch");
    assert_eq!(chat["tool_choice"], "required");
    assert!(request(Mode::Messages, json!({"model": "m", "messages": []})).is_err());
    assert!(
        request(
            Mode::Messages,
            json!({"model": "m", "messages": [{"role": "user", "content": [{"type": "document"}]}]})
        )
        .is_err()
    );
}

#[test]
fn translated_responses_and_messages() {
    let chat = json!({
        "id": "chatcmpl-1",
        "choices": [{
            "message": {
                "role": "assistant",
                "content": "hello",
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "run", "arguments": "{\"a\":1}"}}]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {
            "prompt_tokens": 10,
            "completion_tokens": 4,
            "total_tokens": 14,
            "prompt_tokens_details": {"cached_tokens": 2}
        }
    });
    let acc = Accum::from_chat(&chat);
    let resp = responses_response(&acc, "alias", "resp_abc", 100);
    assert_eq!(resp["object"], "response");
    assert_eq!(resp["status"], "completed");
    assert_eq!(resp["output"][0]["content"][0]["text"], "hello");
    assert_eq!(resp["output"][1]["type"], "function_call");
    assert_eq!(resp["output"][1]["call_id"], "c1");
    assert_eq!(resp["usage"]["input_tokens"], 10);
    assert_eq!(resp["usage"]["input_tokens_details"]["cached_tokens"], 2);
    assert_eq!(resp["usage"]["total_tokens"], 14);

    let msg = messages_response(&acc, "alias", "msg_abc");
    assert_eq!(msg["type"], "message");
    assert_eq!(msg["stop_reason"], "tool_use");
    assert_eq!(msg["content"][0], json!({"type": "text", "text": "hello"}));
    assert_eq!(msg["content"][1]["type"], "tool_use");
    assert_eq!(msg["content"][1]["input"], json!({"a": 1}));
    assert_eq!(msg["usage"]["input_tokens"], 10);
    assert_eq!(msg["usage"]["cache_read_input_tokens"], 2);

    let truncated = Accum::from_chat(&json!({"choices": [{"message": {"content": "x"}, "finish_reason": "length"}]}));
    let resp = responses_response(&truncated, "alias", "resp_t", 1);
    assert_eq!(resp["status"], "incomplete");
    assert_eq!(resp["incomplete_details"]["reason"], "max_output_tokens");
    assert_eq!(messages_response(&truncated, "alias", "msg_t")["stop_reason"], "max_tokens");
}

#[test]
fn stream_accumulation_and_events() {
    let mut acc = Accum::default();
    let mut resp = ResponsesEncoder::new("resp_x".into(), "m".into(), 1);
    let mut anth = AnthropicEncoder::new("msg_x".into(), "m".into());
    let start = resp.start_events();
    assert_eq!(start.len(), 2);
    assert!(start[0].contains("response.created"));
    assert!(anth.start_events()[0].contains("message_start"));

    let first = acc.push_chunk(&json!({"choices": [{"delta": {"content": "hi"}}]}));
    assert_eq!(first.text, "hi");
    assert_eq!(resp.delta_events(&acc, &first).len(), 3);
    assert_eq!(anth.delta_events(&acc, &first).len(), 2);

    let tool = acc.push_chunk(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "run", "arguments": "{\"a\":"}}]}}]}));
    assert_eq!(tool.tools.len(), 1);
    assert!(tool.tools[0].started);
    assert_eq!(tool.tools[0].args, "{\"a\":");
    assert_eq!(resp.delta_events(&acc, &tool).len(), 2);
    assert_eq!(anth.delta_events(&acc, &tool).len(), 2);

    let more = acc.push_chunk(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "1}"}}]}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}}));
    assert!(!more.tools[0].started);
    assert_eq!(more.tools[0].args, "1}");
    assert_eq!(resp.delta_events(&acc, &more).len(), 1);
    assert_eq!(anth.delta_events(&acc, &more).len(), 1);

    let finish = resp.finish_events(&acc);
    assert!(finish.last().unwrap().contains("response.completed"));
    let done = anth.finish_events(&acc);
    assert!(done.iter().any(|e| e.contains("message_stop")));
    assert!(done.iter().any(|e| e.contains("tool_use")) || done.iter().any(|e| e.contains("content_block_stop")));
}
