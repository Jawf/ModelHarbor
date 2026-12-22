use serde::Deserialize;
use serde_json::{Value, json};

const PATCH_PARAMETERS: &str = r#"{"type":"object","properties":{"input":{"type":"string","description":"The complete apply_patch patch text."}},"required":["input"],"additionalProperties":false}"#;
const PATCH_INSTRUCTIONS: &str = r#"Call this function with a JSON object whose input field contains the complete patch text.
Use the Codex apply_patch format, not a conventional git unified diff.
Start with *** Begin Patch and end with *** End Patch.
Use *** Add File: path, *** Delete File: path, or *** Update File: path.
Every added-file content line starts with +.
For updates, use @@; context lines start with one space, removed lines with -, and added lines with +.
Use *** Move to: path for a rename and *** End of File when required by the patch grammar.
Example input:
*** Begin Patch
*** Update File: src/main.go
@@
-old
+new
*** End Patch"#;

pub fn is_apply_patch_tool(tool: &Value) -> bool {
    tool.get("type").and_then(Value::as_str) == Some("custom")
        && tool
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim() == "apply_patch")
}

pub fn parameters() -> Value {
    serde_json::from_str(PATCH_PARAMETERS).unwrap()
}

pub fn description(tool: &Value) -> String {
    let original = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .replace("This is a FREEFORM tool, so do not wrap the patch in JSON.", "");
    let mut out = String::new();
    if !original.trim().is_empty() {
        out.push_str(&original);
        out.push_str("\n\n");
    }
    out.push_str(PATCH_INSTRUCTIONS);
    let grammar = tool
        .get("format")
        .and_then(|f| f.get("definition"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !grammar.is_empty() {
        if grammar.contains("*** Environment ID:") {
            out.push_str("\n\nUse *** Environment ID: as specified by the patch grammar.");
        }
        out.push_str("\n\nOriginal patch grammar:\n");
        out.push_str(grammar);
    }
    out
}

#[allow(dead_code)]
pub fn wrap_input(input: &str) -> String {
    json!({"input": input}).to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchArgs {
    input: String,
}

pub fn unwrap_input(arguments: &str) -> std::result::Result<String, String> {
    match serde_json::from_str::<PatchArgs>(arguments) {
        Ok(v) => Ok(v.input),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("missing field `input`") {
                Err("apply_patch arguments must contain the input field".into())
            } else if msg.contains("unknown field") {
                Err("apply_patch arguments must contain only one input field".into())
            } else if msg.contains("invalid type:") && msg.contains("expected a string") {
                Err("apply_patch input must be a string".into())
            } else if msg.contains("trailing characters") {
                Err("apply_patch arguments must not contain trailing JSON".into())
            } else if msg.contains("expected value") || msg.contains("EOF while parsing") {
                Err(format!("decode apply_patch arguments object: {msg}"))
            } else {
                Err(format!("apply_patch arguments must be a JSON object: {msg}"))
            }
        }
    }
}

#[derive(Default, Clone)]
pub struct ApplyPatchInputDecoder {
    phase: u8,
    key_raw: Vec<u8>,
    escape_raw: Vec<u8>,
    utf8_pending: Vec<u8>,
    high_surrogate: u16,
    input: Vec<u8>,
    finished: bool,
    err: Option<String>,
}

const BEFORE_OBJECT: u8 = 0;
const BEFORE_KEY: u8 = 1;
const IN_KEY: u8 = 2;
const BEFORE_COLON: u8 = 3;
const BEFORE_VALUE: u8 = 4;
const IN_VALUE: u8 = 5;
const AFTER_VALUE: u8 = 6;
const COMPLETE: u8 = 7;

fn json_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n')
}
fn hex(c: u8) -> Option<u16> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as u16),
        b'a'..=b'f' => Some((c - b'a') as u16 + 10),
        b'A'..=b'F' => Some((c - b'A') as u16 + 10),
        _ => None,
    }
}

impl ApplyPatchInputDecoder {
    pub fn push(&mut self, fragment: &str) -> std::result::Result<String, String> {
        if let Some(e) = &self.err {
            return Err(e.clone());
        }
        if self.finished {
            if fragment.is_empty() {
                return Ok(String::new());
            }
            return Err(self.fail("apply_patch arguments received after completion"));
        }
        let start = self.input.len();
        for &c in fragment.as_bytes() {
            match self.phase {
                BEFORE_OBJECT => {
                    if json_space(c) {
                        continue;
                    }
                    if c != b'{' {
                        return Err(
                            self.fail("apply_patch arguments must be a JSON object")
                        );
                    }
                    self.phase = BEFORE_KEY;
                }
                BEFORE_KEY => {
                    if json_space(c) {
                        continue;
                    }
                    if c != b'"' {
                        return Err(
                            self.fail("apply_patch arguments must contain the input field")
                        );
                    }
                    self.key_raw.push(c);
                    self.phase = IN_KEY;
                }
                IN_KEY => {
                    self.key_raw.push(c);
                    if !self.escape_raw.is_empty() {
                        self.escape_raw.clear();
                        continue;
                    }
                    if c == b'\\' {
                        self.escape_raw.push(c);
                        continue;
                    }
                    if c < 0x20 {
                        return Err(self
                            .fail("invalid control character in apply_patch input key"));
                    }
                    if c == b'"' {
                        let key: String = serde_json::from_slice(&self.key_raw).map_err(|e| {
                            self.err = Some(format!("decode apply_patch input key: {e}"));
                            self.err.clone().unwrap()
                        })?;
                        if key != "input" {
                            return Err(self.fail(
                                "apply_patch arguments must contain the input field",
                            ));
                        }
                        self.key_raw.clear();
                        self.phase = BEFORE_COLON;
                    }
                }
                BEFORE_COLON => {
                    if json_space(c) {
                        continue;
                    }
                    if c != b':' {
                        return Err(self
                            .fail("apply_patch input key must be followed by a colon"));
                    }
                    self.phase = BEFORE_VALUE;
                }
                BEFORE_VALUE => {
                    if json_space(c) {
                        continue;
                    }
                    if c != b'"' {
                        return Err(self.fail("apply_patch input must be a string"));
                    }
                    self.phase = IN_VALUE;
                }
                IN_VALUE => {
                    if let Err(e) = self.consume_value(c) {
                        return Err(self.fail(&e));
                    }
                }
                AFTER_VALUE => {
                    if json_space(c) {
                        continue;
                    }
                    if c != b'}' {
                        return Err(self.fail(
                            "apply_patch arguments must contain only one input field",
                        ));
                    }
                    self.phase = COMPLETE;
                }
                COMPLETE => {
                    if !json_space(c) {
                        return Err(self
                            .fail("apply_patch arguments must not contain trailing JSON"));
                    }
                }
                _ => {}
            }
        }
        Ok(String::from_utf8_lossy(&self.input[start..]).into_owned())
    }

    fn consume_value(&mut self, c: u8) -> std::result::Result<(), String> {
        if !self.utf8_pending.is_empty() || c >= 0x80 {
            if !self.escape_raw.is_empty() || self.high_surrogate != 0 {
                return Err("invalid Unicode escape in apply_patch input".into());
            }
            self.utf8_pending.push(c);
            let n = self.utf8_pending.len();
            let valid_len = if self.utf8_pending[0] < 0x80 {
                Some(1)
            } else if self.utf8_pending[0] >> 5 == 0b110 {
                Some(2)
            } else if self.utf8_pending[0] >> 4 == 0b1110 {
                Some(3)
            } else if self.utf8_pending[0] >> 3 == 0b11110 {
                Some(4)
            } else {
                None
            };
            let Some(need) = valid_len else {
                return Err("invalid UTF-8 in apply_patch input".into());
            };
            if n < need {
                return Ok(());
            }
            if n != need || std::str::from_utf8(&self.utf8_pending).is_err() {
                return Err("invalid UTF-8 in apply_patch input".into());
            }
            self.input.extend_from_slice(&self.utf8_pending);
            self.utf8_pending.clear();
            return Ok(());
        }
        if !self.escape_raw.is_empty() {
            self.escape_raw.push(c);
            if self.escape_raw.len() == 2 {
                if self.high_surrogate != 0 && c != b'u' {
                    return Err(
                        "apply_patch input high surrogate requires a low surrogate".into()
                    );
                }
                let decoded = match c {
                    b'u' => return Ok(()),
                    b'"' | b'\\' | b'/' => c,
                    b'b' => 8,
                    b'f' => 12,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    _ => return Err("invalid escape in apply_patch input".into()),
                };
                self.input.push(decoded);
                self.escape_raw.clear();
                return Ok(());
            }
            if hex(c).is_none() {
                return Err("invalid Unicode escape in apply_patch input".into());
            }
            if self.escape_raw.len() < 6 {
                return Ok(());
            }
            let mut code = 0u16;
            for &d in &self.escape_raw[2..] {
                code = (code << 4) | hex(d).unwrap();
            }
            self.escape_raw.clear();
            if self.high_surrogate != 0 {
                if !(0xdc00..=0xdfff).contains(&code) {
                    return Err(
                        "apply_patch input high surrogate requires a low surrogate".into()
                    );
                }
                let hi = self.high_surrogate as u32;
                let lo = code as u32;
                let cp = 0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00);
                if let Some(ch) = char::from_u32(cp) {
                    let mut buf = [0u8; 4];
                    self.input.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                self.high_surrogate = 0;
            } else if (0xd800..=0xdbff).contains(&code) {
                self.high_surrogate = code;
            } else if (0xdc00..=0xdfff).contains(&code) {
                return Err("unpaired low surrogate in apply_patch input".into());
            } else if let Some(ch) = char::from_u32(code as u32) {
                let mut buf = [0u8; 4];
                self.input.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            return Ok(());
        }
        if self.high_surrogate != 0 && c != b'\\' {
            return Err("apply_patch input high surrogate requires a low surrogate".into());
        }
        match c {
            b'\\' => self.escape_raw.push(c),
            b'"' => self.phase = AFTER_VALUE,
            0..=0x1f => return Err("invalid control character in apply_patch input".into()),
            _ => self.input.push(c),
        }
        Ok(())
    }

    pub fn finish(&mut self, arguments: &str) -> std::result::Result<String, String> {
        if let Some(e) = &self.err {
            return Err(e.clone());
        }
        let input = match unwrap_input(arguments) {
            Ok(v) => v,
            Err(e) => return Err(self.fail(&e)),
        };
        let mut final_dec = ApplyPatchInputDecoder::default();
        if let Err(e) = final_dec.push(arguments) {
            return Err(self.fail(&e));
        }
        if self.finished {
            if input != self.input_string() {
                return Err(self.fail("conflicting apply_patch arguments completion"));
            }
            return Ok(String::new());
        }
        let current = self.input_string();
        if !input.starts_with(&current) {
            return Err(self.fail("final apply_patch input conflicts with streamed input"));
        }
        let tail = input[current.len()..].to_owned();
        self.input.extend_from_slice(tail.as_bytes());
        self.finished = true;
        self.phase = COMPLETE;
        self.key_raw.clear();
        self.escape_raw.clear();
        self.utf8_pending.clear();
        self.high_surrogate = 0;
        Ok(tail)
    }
    pub fn input_string(&self) -> String {
        String::from_utf8_lossy(&self.input).into_owned()
    }
    fn fail(&mut self, e: &str) -> String {
        self.err = Some(e.to_owned());
        e.to_owned()
    }
}

#[derive(Clone)]
pub struct ApplyPatchCallState {
    pub item_id: String,
    pub call_id: String,
    #[allow(dead_code)]
    pub name: String,
    #[allow(dead_code)]
    pub namespace: String,
    pub output_index: usize,
    pub decoder: ApplyPatchInputDecoder,
}

impl ApplyPatchCallState {
    pub fn push_arguments(&mut self, fragment: &str) -> std::result::Result<String, String> {
        self.decoder.push(fragment)
    }
    pub fn finish_arguments(
        &mut self,
        arguments: &str,
    ) -> std::result::Result<(String, String), String> {
        let tail = self.decoder.finish(arguments)?;
        Ok((tail, self.decoder.input_string()))
    }
}

pub fn apply_patch_failure(response_id: &str, sequence: u64) -> Value {
    json!({
        "type":"response.failed",
        "sequence_number":sequence,
        "response":{
            "id":response_id,
            "object":"response",
            "status":"failed",
            "error":{
                "type":"server_error",
                "code":"invalid_tool_arguments",
                "message":"Invalid apply_patch tool arguments received from upstream.",
                "param":null
            }
        }
    })
}
