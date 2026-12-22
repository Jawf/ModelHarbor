mod apply_patch;
mod claude;
mod responses;
mod util;

use super::*;
use serde_json::json;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

fn bad_request(message: String) -> Error {
    Error(400, Box::leak(message.into_boxed_str()))
}

fn check_stream(v: &Value) -> Result<()> {
    if let Some(stream) = v.get("stream") {
        if !stream.is_boolean() {
            return Err(Error(400, "请检查 stream"));
        }
    }
    Ok(())
}

pub fn request(mode: Mode, v: &Value) -> Result<Value> {
    match mode {
        Mode::Chat => {
            if !v.get("messages").is_some_and(Value::is_array) {
                return Err(Error(400, "请检查 messages"));
            }
            if let Some(stream) = v.get("stream") {
                if !stream.is_boolean() {
                    return Err(Error(400, "请检查 stream"));
                }
            }
            Ok(v.clone())
        }
        Mode::Responses => {
            check_stream(v)?;
            let model = v
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "需要有效的模型名"))?;
            let mut out = responses::responses_request(model, v, true).map_err(bad_request)?;
            force_stream(&mut out);
            Ok(out)
        }
        Mode::Messages => {
            check_stream(v)?;
            if !v
                .get("messages")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                return Err(Error(400, "请检查 messages"));
            }
            let model = v
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(Error(400, "需要有效的模型名"))?;
            let mut out = claude::claude_request(model, v, true).map_err(bad_request)?;
            force_stream(&mut out);
            Ok(out)
        }
    }
}

fn force_stream(out: &mut Value) {
    if let Some(o) = out.as_object_mut() {
        o.insert("stream".into(), json!(true));
        let mut so = o
            .get("stream_options")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        so.insert("include_usage".into(), json!(true));
        o.insert("stream_options".into(), Value::Object(so));
    }
}

pub fn client_stream(mode: Mode, v: &Value) -> bool {
    let _ = mode;
    v.get("stream").and_then(Value::as_bool).unwrap_or(false)
}

pub fn responses_stream(
    model: &str,
    original: &Value,
    translated: &Value,
) -> responses::ResponsesStream {
    responses::ResponsesStream::new(model, original, translated)
}

pub fn claude_stream(original: &Value) -> claude::ClaudeStream {
    claude::ClaudeStream::new(original)
}

pub fn responses_non_stream(original: &Value, translated: &Value, root: &Value) -> Value {
    responses::responses_non_stream(original, translated, root)
}

pub fn claude_non_stream(original: &Value, root: &Value) -> Value {
    claude::claude_non_stream(original, root)
}

pub fn base64_encode(data: &[u8]) -> String {
    claude::b64_encode(data)
}

pub fn error_event(mode: Mode, message: &str) -> String {
    match mode {
        Mode::Messages => format!(
            "event: error\ndata: {}\n\n",
            json!({"type":"error","error":{"type":"api_error","message":message}})
        ),
        Mode::Responses => format!(
            "event: error\ndata: {}\n\n",
            json!({"type":"error","code":"server_error","message":message,"param":null})
        ),
        Mode::Chat => format!(
            "data: {}\n\n",
            json!({"error":{"message":message,"type":"api_error","param":null,"code":null}})
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn responses_preserves_previous_response_id_and_text_format() {
        let input = json!({
            "model":"gpt-5",
            "previous_response_id":"resp_1",
            "instructions":"be brief",
            "input":"hello",
            "max_output_tokens":32,
            "text":{"format":{"type":"json_schema","name":"x","schema":{"type":"object"}}}
        });
        let out = request(Mode::Responses, &input).unwrap();
        assert!(out.get("previous_response_id").is_none());
        let root = json!({
            "id":"chatcmpl-1",
            "model":"m",
            "choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
        });
        let completed = responses_non_stream(&input, &out, &root);
        assert_eq!(completed["previous_response_id"], json!("resp_1"));
        assert_eq!(out["stream"], json!(true));
        assert_eq!(out["stream_options"]["include_usage"], json!(true));
        assert_eq!(out["max_tokens"], json!(32));
        assert_eq!(out["messages"][0]["role"], json!("system"));
        assert_eq!(out["response_format"]["type"], json!("json_schema"));
    }

    #[test]
    fn responses_translates_function_call_roundtrip() {
        let input = json!({
            "model":"m",
            "input":[
                {"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]},
                {"type":"function_call","call_id":"call_1","name":"lookup","arguments":"{\"q\":1}"},
                {"type":"function_call_output","call_id":"call_1","output":"ok"}
            ],
            "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}],
            "tool_choice":{"type":"function","name":"lookup"}
        });
        let out = request(Mode::Responses, &input).unwrap();
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["role"], json!("user"));
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["name"], json!("lookup"));
        assert_eq!(msgs[2]["role"], json!("tool"));
        assert_eq!(msgs[2]["tool_call_id"], json!("call_1"));
        assert_eq!(out["tool_choice"]["function"]["name"], json!("lookup"));
    }

    #[test]
    fn claude_maps_thinking_and_tool_choice() {
        let input = json!({
            "model":"claude",
            "max_tokens":100,
            "thinking":{"type":"enabled","budget_tokens":2048},
            "messages":[
                {"role":"user","content":"hi"},
                {"role":"assistant","content":[{"type":"thinking","thinking":"plan","signature":"s"},{"type":"text","text":"hello"},{"type":"tool_use","id":"tu1","name":"bash","input":{"command":"ls"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"tu1","content":"out"}]}
            ],
            "tools":[{"name":"bash","description":"run","input_schema":{"type":"object","properties":{"command":{"type":"string"}},"pattern":"^[^\\p{L}]*$"}}],
            "tool_choice":{"type":"any"}
        });
        let out = request(Mode::Messages, &input).unwrap();
        assert_eq!(out["reasoning_effort"], json!("medium"));
        assert_eq!(out["tool_choice"], json!("required"));
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[1]["reasoning_content"], json!("plan"));
        assert_eq!(msgs[1]["tool_calls"][0]["id"], json!("tu1"));
        assert_eq!(msgs[2]["role"], json!("tool"));
        assert!(out["tools"][0]["function"]["parameters"].get("pattern").is_none());
    }

    #[test]
    fn claude_non_stream_builds_blocks_and_usage() {
        let original = json!({"model":"claude","stream":true,"tools":[{"name":"Bash"}]});
        let root = json!({
            "id":"chatcmpl-1",
            "model":"m",
            "choices":[{"message":{"reasoning_content":"think","content":"hi","tool_calls":[{"id":"c1","function":{"name":"bash","arguments":"{\"a\":1}"}}]},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14,"prompt_tokens_details":{"cached_tokens":2}}
        });
        let out = claude_non_stream(&original, &root);
        assert_eq!(out["content"][0]["type"], json!("thinking"));
        assert_eq!(out["content"][1]["text"], json!("hi"));
        assert_eq!(out["content"][2]["name"], json!("Bash"));
        assert_eq!(out["stop_reason"], json!("tool_use"));
        assert_eq!(out["usage"]["input_tokens"], json!(8));
        assert_eq!(out["usage"]["output_tokens"], json!(4));
        assert_eq!(out["usage"]["cache_read_input_tokens"], json!(2));
    }

    #[test]
    fn responses_stream_state_machine() {
        let original = json!({"model":"m","stream":true,"input":"hi"});
        let translated = json!({"model":"m","stream":true});
        let mut st = responses_stream("m", &original, &translated);
        let mut out = vec![];
        out.extend(st.process_line("data: {\"id\":\"chatcmpl-9\",\"model\":\"m\",\"created\":1,\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}"));
        out.extend(st.process_line("data: {\"id\":\"chatcmpl-9\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}"));
        out.extend(st.process_line("data: {\"id\":\"chatcmpl-9\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1,\"total_tokens\":3}}"));
        out.extend(st.process_line("data: [DONE]"));
        let all = out.join("");
        assert!(all.contains("response.created"));
        assert!(all.contains("response.output_text.delta"));
        assert!(all.contains("\"text\":\"ok\""));
        assert!(all.contains("response.completed"));
        assert!(all.contains("\"total_tokens\":3"));
    }

    #[test]
    fn responses_translates_namespace_custom_shell_and_additional_tools() {
        let input = json!({
            "model":"m",
            "input":[
                {"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]},
                {"type":"additional_tools","tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]},
                {"type":"function_call","call_id":"c1","namespace":"ns","name":"run","arguments":"{\"q\":1}"},
                {"type":"function_call_output","call_id":"c1","output":"ok"},
                {"type":"custom_tool_call","call_id":"c2","namespace":"ns","name":"patch","input":"*** Begin Patch\n*** End Patch"},
                {"type":"custom_tool_call_output","call_id":"c2","output":"applied"},
                {"type":"shell_call","call_id":"sh1","action":{"commands":["echo hi"]},"environment":{"type":"local"}},
                {"type":"shell_call_output","call_id":"sh1","output":[{"stdout":"hi","stderr":"","outcome":{"type":"exit","exit_code":0}}]}
            ],
            "tools":[
                {"type":"namespace","name":"ns","tools":[
                    {"type":"function","name":"run","parameters":{"type":"object"}},
                    {"type":"custom","name":"patch","description":"patch files"}
                ]},
                {"type":"shell","environment":{"type":"local"}}
            ],
            "tool_choice":{"type":"custom","namespace":"ns","name":"patch"},
            "parallel_tool_calls":false
        });
        let out = request(Mode::Responses, &input).unwrap();
        let names: Vec<&str> = out["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["ns__run", "ns__patch", "__cpa_local_shell", "lookup"]);
        let patch = out["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["function"]["name"] == json!("ns__patch"))
            .unwrap();
        assert_eq!(patch["function"]["parameters"]["required"], json!(["input"]));
        assert_eq!(patch["function"]["description"], json!("patch files"));
        let shell = out["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["function"]["name"] == json!("__cpa_local_shell"))
            .unwrap();
        assert_eq!(shell["function"]["parameters"]["required"], json!(["commands"]));
        assert_eq!(out["tool_choice"]["function"]["name"], json!("ns__patch"));
        assert_eq!(out["parallel_tool_calls"], json!(false));

        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["role"], json!("user"));
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["name"], json!("ns__run"));
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["arguments"], json!("{\"q\":1}"));
        assert_eq!(msgs[2]["role"], json!("tool"));
        assert_eq!(msgs[2]["tool_call_id"], json!("c1"));
        assert_eq!(msgs[2]["content"], json!("ok"));
        assert_eq!(msgs[3]["tool_calls"][0]["function"]["name"], json!("ns__patch"));
        let patch_args: Value =
            serde_json::from_str(msgs[3]["tool_calls"][0]["function"]["arguments"].as_str().unwrap())
                .unwrap();
        assert_eq!(patch_args["input"], json!("*** Begin Patch\n*** End Patch"));
        assert_eq!(msgs[4]["tool_call_id"], json!("c2"));
        assert_eq!(msgs[4]["content"], json!("applied"));
        assert_eq!(msgs[5]["tool_calls"][0]["function"]["name"], json!("__cpa_local_shell"));
        let shell_args: Value =
            serde_json::from_str(msgs[5]["tool_calls"][0]["function"]["arguments"].as_str().unwrap())
                .unwrap();
        assert_eq!(shell_args["commands"], json!(["echo hi"]));
        assert_eq!(msgs[6]["tool_call_id"], json!("sh1"));
        assert!(msgs[6]["content"].as_str().unwrap().contains("hi"));
    }

    #[test]
    fn responses_apply_patch_tool_roundtrip() {
        let input = json!({
            "model":"m",
            "input":"hi",
            "tools":[{
                "type":"custom",
                "name":"apply_patch",
                "description":"Use patch",
                "format":{"type":"grammar","definition":"start: file_patch\nfile_patch: \"*** Begin Patch\" \"*** End Patch\""}
            }]
        });
        let out = request(Mode::Responses, &input).unwrap();
        let tool = &out["tools"][0];
        assert_eq!(tool["function"]["name"], json!("apply_patch"));
        assert_eq!(tool["function"]["parameters"]["required"], json!(["input"]));
        assert_eq!(tool["function"]["parameters"]["additionalProperties"], json!(false));
        let desc = tool["function"]["description"].as_str().unwrap();
        assert!(desc.contains("Use patch"));
        assert!(desc.contains("*** Begin Patch"));
        assert!(desc.contains("Original patch grammar:"));
        assert!(desc.contains("start: file_patch"));

        let root = json!({
            "id":"chatcmpl-patch",
            "model":"m",
            "choices":[{
                "index":0,
                "message":{
                    "content":null,
                    "tool_calls":[{
                        "id":"call_p",
                        "type":"function",
                        "function":{
                            "name":"apply_patch",
                            "arguments":"{\"input\":\"*** Begin Patch\\n*** Update File: a.txt\\n@@\\n-old\\n+new\\n*** End Patch\"}"
                        }
                    }]
                },
                "finish_reason":"tool_calls"
            }]
        });
        let response = responses_non_stream(&input, &out, &root);
        assert_eq!(response["status"], json!("completed"));
        assert_eq!(response["output"][0]["type"], json!("custom_tool_call"));
        assert_eq!(response["output"][0]["call_id"], json!("call_p"));
        assert_eq!(response["output"][0]["name"], json!("apply_patch"));
        assert_eq!(
            response["output"][0]["input"],
            json!("*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch")
        );

        let bad_root = json!({
            "id":"chatcmpl-bad",
            "choices":[{
                "index":0,
                "message":{
                    "tool_calls":[{
                        "id":"call_p",
                        "type":"function",
                        "function":{"name":"apply_patch","arguments":"{\"input\":123}"}
                    }]
                },
                "finish_reason":"tool_calls"
            }]
        });
        let bad = responses_non_stream(&input, &out, &bad_root);
        assert_eq!(bad["status"], json!("failed"));
        assert_eq!(bad["error"]["code"], json!("invalid_tool_arguments"));
    }

    #[test]
    fn responses_apply_patch_stream_decodes_and_fails_cleanly() {
        let input = json!({
            "model":"m",
            "stream":true,
            "input":"hi",
            "tools":[{"type":"custom","name":"apply_patch"}]
        });
        let translated = request(Mode::Responses, &input).unwrap();

        let mut st = responses_stream("m", &input, &translated);
        let mut out = vec![];
        let chunk1 = json!({
            "id":"chatcmpl-p",
            "created":1,
            "choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,"id":"call_p","type":"function",
                "function":{"name":"apply_patch","arguments":"{\"input\":\"*** Begin Patch\\n*** Add File: a.txt\\n"}
            }]}}]
        });
        let chunk2 = json!({
            "id":"chatcmpl-p",
            "choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,
                "function":{"arguments":"+hi\\u0021\\n*** End Patch\"}"}
            }]}}]
        });
        let chunk3 = json!({
            "id":"chatcmpl-p",
            "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}
        });
        out.extend(st.process_line(&format!("data: {chunk1}")));
        out.extend(st.process_line(&format!("data: {chunk2}")));
        out.extend(st.process_line(&format!("data: {chunk3}")));
        out.extend(st.process_line("data: [DONE]"));
        let all = out.join("");
        assert!(all.contains("response.output_item.added"));
        assert!(all.contains("\"type\":\"custom_tool_call\""));
        assert!(all.contains("response.custom_tool_call_input.delta"));
        assert!(all.contains("+hi!\\n*** End Patch"));
        assert!(all.contains("response.custom_tool_call_input.done"));
        assert!(all.contains("\"type\":\"custom_tool_call\""));
        assert!(all.contains("*** Add File: a.txt\\n+hi!\\n*** End Patch"));
        assert!(all.contains("response.output_item.done"));
        assert!(all.contains("response.completed"));
        assert!(!all.contains("response.failed"));
        assert!(!all.contains("[DONE]"));

        let mut bad = responses_stream("m", &input, &translated);
        let mut bad_out = vec![];
        let bad_chunk = json!({
            "id":"chatcmpl-bad",
            "choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,"id":"call_b","type":"function",
                "function":{"name":"apply_patch","arguments":"{\"input\":123}"}
            }]}}]
        });
        bad_out.extend(bad.process_line(&format!("data: {bad_chunk}")));
        bad_out.extend(bad.process_line("data: [DONE]"));
        let bad_all = bad_out.join("");
        assert!(bad_all.contains("response.failed"));
        assert!(bad_all.contains("invalid_tool_arguments"));
        assert!(!bad_all.contains("response.completed"));

        let mut eof = responses_stream("m", &input, &translated);
        let mut eof_out = vec![];
        eof_out.extend(eof.process_line(&format!("data: {chunk1}")));
        eof_out.extend(eof.finalize_eof());
        let eof_all = eof_out.join("");
        assert!(eof_all.contains("response.failed"));
        assert!(eof_all.contains("invalid_tool_arguments"));
    }

    #[test]
    fn responses_shell_stream_validates_action_and_echoes_request_fields() {
        let input = json!({
            "model":"m",
            "stream":true,
            "input":"hi",
            "tools":[{"type":"shell","environment":{"type":"local"}}],
            "temperature":0.2,
            "metadata":{"trace":"t1"},
            "max_output_tokens":64
        });
        let translated = request(Mode::Responses, &input).unwrap();
        assert_eq!(translated["tools"][0]["function"]["name"], json!("__cpa_local_shell"));

        let mut st = responses_stream("m", &input, &translated);
        let mut out = vec![];
        let call = json!({
            "id":"chatcmpl-sh",
            "created":5,
            "choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,"id":"call_sh","type":"function",
                "function":{"name":"__cpa_local_shell","arguments":"{\"commands\":[\"ls\"],\"timeout_ms\":1000}"}
            }]}}]
        });
        let finish = json!({
            "id":"chatcmpl-sh",
            "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]
        });
        out.extend(st.process_line(&format!("data: {call}")));
        out.extend(st.process_line(&format!("data: {finish}")));
        out.extend(st.process_line("data: [DONE]"));
        let all = out.join("");
        assert!(all.contains("\"type\":\"shell_call\""));
        assert!(all.contains("\"commands\":[\"ls\"]"));
        assert!(all.contains("\"timeout_ms\":1000"));
        assert!(all.contains("response.completed"));
        assert!(all.contains("\"metadata\":{\"trace\":\"t1\"}"));
        assert!(all.contains("\"temperature\":0.2"));
        assert!(all.contains("\"max_output_tokens\":64"));

        let mut bad = responses_stream("m", &input, &translated);
        let mut bad_out = vec![];
        let bad_call = json!({
            "id":"chatcmpl-sh",
            "choices":[{"index":0,"delta":{"tool_calls":[{
                "index":0,"id":"call_sh","type":"function",
                "function":{"name":"__cpa_local_shell","arguments":"{\"commands\":[\" \"]}"}
            }]}}]
        });
        bad_out.extend(bad.process_line(&format!("data: {bad_call}")));
        bad_out.extend(bad.process_line("data: [DONE]"));
        let bad_all = bad_out.join("");
        assert!(bad_all.contains("response.failed"));
        assert!(bad_all.contains("invalid_tool_arguments"));

        let root = json!({
            "id":"chatcmpl-sh",
            "choices":[{"index":0,"message":{"content":"partial"},"finish_reason":"length"}],
            "usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}
        });
        let mut non_stream_in = input.clone();
        non_stream_in["stream"] = json!(false);
        let translated_ns = request(Mode::Responses, &non_stream_in).unwrap();
        let response = responses_non_stream(&non_stream_in, &translated_ns, &root);
        assert_eq!(response["status"], json!("incomplete"));
        assert_eq!(response["incomplete_details"]["reason"], json!("max_output_tokens"));
        assert_eq!(response["metadata"]["trace"], json!("t1"));
        assert_eq!(response["max_output_tokens"], json!(64));
        assert_eq!(response["usage"]["total_tokens"], json!(6));
    }

    #[test]
    fn claude_thinking_modes_and_tool_result_image_relay() {
        let base = json!({
            "model":"claude",
            "max_tokens":200,
            "messages":[{"role":"user","content":"hi"}]
        });
        let adaptive = json!({
            "model":"claude",
            "max_tokens":200,
            "thinking":{"type":"adaptive"},
            "output_config":{"effort":"high"},
            "messages":[{"role":"user","content":"hi"}]
        });
        assert_eq!(
            request(Mode::Messages, &adaptive).unwrap()["reasoning_effort"],
            json!("high")
        );
        let adaptive_default = json!({
            "model":"claude",
            "max_tokens":200,
            "thinking":{"type":"auto"},
            "messages":[{"role":"user","content":"hi"}]
        });
        assert_eq!(
            request(Mode::Messages, &adaptive_default).unwrap()["reasoning_effort"],
            json!("xhigh")
        );
        let disabled = json!({
            "model":"claude",
            "max_tokens":200,
            "thinking":{"type":"disabled"},
            "messages":[{"role":"user","content":"hi"}]
        });
        assert_eq!(
            request(Mode::Messages, &disabled).unwrap()["reasoning_effort"],
            json!("none")
        );
        assert!(request(Mode::Messages, &base).unwrap().get("reasoning_effort").is_none());

        let relay = json!({
            "model":"claude",
            "max_tokens":200,
            "messages":[
                {"role":"user","content":"check image"},
                {"role":"assistant","content":[
                    {"type":"thinking","thinking":"plan","signature":"sig"},
                    {"type":"tool_use","id":"tu_img","name":"view","input":{"path":"a.png"}}
                ]},
                {"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"tu_img","content":[
                        {"type":"text","text":"see"},
                        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"QUJD"}}
                    ]}
                ]}
            ],
            "tools":[{"name":"view","description":"view image","input_schema":{"type":"object"}}]
        });
        let out = request(Mode::Messages, &relay).unwrap();
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[1]["reasoning_content"], json!("plan"));
        assert_eq!(msgs[1]["tool_calls"][0]["id"], json!("tu_img"));
        assert_eq!(msgs[2]["role"], json!("tool"));
        let relay_user = msgs.iter().find(|m| {
            m["role"] == json!("user")
                && m["content"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|p| p["type"] == json!("image_url")))
        });
        let relay_user = relay_user.expect("relayed tool result image");
        assert!(relay_user["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["text"]
                .as_str()
                .is_some_and(|t| t.contains("preceding tool call"))));
        assert!(relay_user["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["image_url"]["url"] == json!("data:image/png;base64,QUJD")));
    }
}
