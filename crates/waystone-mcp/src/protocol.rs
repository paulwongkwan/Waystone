use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Typed transport and RPC error for upstream MCP clients (avoids stringly-typed matching).
#[derive(Debug, Clone, thiserror::Error)]
pub enum TransportError {
    #[error("Unauthorized (HTTP 401): {message}")]
    Unauthorized {
        www_authenticate: Option<String>,
        message: String,
    },
    #[error("Session expired: {0}")]
    SessionExpired(String),
    #[error("Timed out: {0}")]
    Timeout(String),
    #[error("Broken pipe / transport closed: {0}")]
    BrokenPipe(String),
    #[error("Remote MCP HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("JSON-RPC error {code}: {message}")]
    RpcError { code: i64, message: String },
    #[error("{0}")]
    Other(String),
}

impl TransportError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized { .. })
    }
    pub fn is_session_expired(&self) -> bool {
        matches!(self, Self::SessionExpired(_))
    }
    pub fn is_broken_pipe_or_timeout(&self) -> bool {
        matches!(self, Self::BrokenPipe(_) | Self::Timeout(_))
    }
}

fn deserialize_optional_id<'de, D>(deserializer: D) -> std::result::Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Value::deserialize(deserializer)?))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_id",
        skip_serializing_if = "Option::is_none"
    )]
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
        let s = serde_json::to_string(v).unwrap_or_else(|_| v.to_string());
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

    #[test]
    fn json_rpc_request_distinguishes_missing_id_from_explicit_null_id() {
        let notif: JsonRpcRequest =
            serde_json::from_str(r#"{"jsonrpc":"2.0","method":"ping"}"#).unwrap();
        assert!(notif.id.is_none());

        let null_id_req: JsonRpcRequest =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#).unwrap();
        assert_eq!(null_id_req.id, Some(Value::Null));

        let resp = JsonRpcResponse::err(Some(Value::Null), -32600, "Invalid Request");
        let v = serde_json::to_value(&resp).unwrap();
        assert!(v.as_object().unwrap().contains_key("id"));
        assert!(v["id"].is_null());
    }
}
