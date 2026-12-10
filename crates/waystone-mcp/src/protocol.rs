use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcResponse {
    pub fn ok(id: Option<Value>, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Option<Value>, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_schema")]
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
}

fn default_schema() -> Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpContent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCallToolResult {
    pub content: Vec<McpContent>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, Value>,
}

impl McpContent {
    pub fn text(s: impl Into<String>) -> Self {
        Self {
            kind: "text".into(),
            text: Some(s.into()),
            extra: serde_json::Map::new(),
        }
    }

    pub fn image(data: String, mime_type: impl Into<String>) -> Self {
        let mut extra = serde_json::Map::new();
        extra.insert("data".into(), Value::String(data));
        extra.insert("mimeType".into(), Value::String(mime_type.into()));
        Self {
            kind: "image".into(),
            text: None,
            extra,
        }
    }
}

impl McpCallToolResult {
    pub fn text(s: impl Into<String>) -> Self {
        Self {
            content: vec![McpContent {
                kind: "text".into(),
                text: Some(s.into()),
                extra: serde_json::Map::new(),
            }],
            is_error: false,
            extra: serde_json::Map::new(),
        }
    }

    pub fn json_text(v: &Value) -> Self {
        let s = serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string());
        Self::text(s)
    }

    pub fn error(s: impl Into<String>) -> Self {
        Self {
            content: vec![McpContent {
                kind: "text".into(),
                text: Some(s.into()),
                extra: serde_json::Map::new(),
            }],
            is_error: true,
            extra: serde_json::Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_call_tool_result_preserves_image_resource_and_structured_content() {
        let raw = json!({
            "content": [
                {
                    "type": "image",
                    "data": "iVBORw0KGgo=",
                    "mimeType": "image/png"
                },
                {
                    "type": "resource",
                    "resource": { "uri": "file:///a.txt", "text": "hello" }
                }
            ],
            "isError": false,
            "structuredContent": { "count": 2, "ok": true }
        });

        let parsed: McpCallToolResult = serde_json::from_value(raw).unwrap();
        let re_encoded = serde_json::to_value(&parsed).unwrap();
        assert_eq!(re_encoded["content"][0]["type"], "image");
        assert_eq!(re_encoded["content"][0]["data"], "iVBORw0KGgo=");
        assert_eq!(re_encoded["content"][0]["mimeType"], "image/png");
        assert_eq!(re_encoded["content"][1]["resource"]["uri"], "file:///a.txt");
        assert_eq!(re_encoded["structuredContent"]["count"], 2);
    }
}
