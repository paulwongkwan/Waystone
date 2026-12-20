use waystone_core::AgentKind;

use crate::gui::WaystoneWindow;

pub fn set_banner(w: &WaystoneWindow, is_err: bool, msg: impl Into<String>) {
    w.set_banner_is_error(is_err);
    w.set_status_banner(msg.into().into());
}

pub fn parse_agent_kind(id: &str) -> Option<AgentKind> {
    match id {
        "claude_code" => Some(AgentKind::ClaudeCode),
        "claude_desktop" => Some(AgentKind::ClaudeDesktop),
        "vscode" => Some(AgentKind::VsCode),
        "cursor" => Some(AgentKind::Cursor),
        "windsurf" => Some(AgentKind::Windsurf),
        "gemini_cli" => Some(AgentKind::GeminiCli),
        "antigravity" => Some(AgentKind::Antigravity),
        "codex" => Some(AgentKind::Codex),
        "cline" => Some(AgentKind::Cline),
        "zed" => Some(AgentKind::Zed),
        "opencode" => Some(AgentKind::OpenCode),
        "qwen_code" => Some(AgentKind::QwenCode),
        "copilot_cli" => Some(AgentKind::CopilotCli),
        "roo_code" => Some(AgentKind::RooCode),
        "kiro" => Some(AgentKind::Kiro),
        "amp" => Some(AgentKind::Amp),
        "lmstudio" => Some(AgentKind::LmStudio),
        "freebuff_cli" => Some(AgentKind::FreebuffCli),
        "freebuff_desktop" => Some(AgentKind::FreebuffDesktop),
        "hermes" => Some(AgentKind::Hermes),
        "pi_agent" => Some(AgentKind::PiAgent),
        _ => None,
    }
}

pub fn redact_secrets_for_export(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let low = line.to_ascii_lowercase();
        let sensitive_key = low.contains("token")
            || low.contains("secret")
            || low.contains("password")
            || low.contains("api_key")
            || low.contains("apikey")
            || low.contains("authorization")
            || low.contains("bearer");
        if sensitive_key {
            if let Some((lhs, _)) = line.split_once('=') {
                out.push_str(lhs);
                out.push_str("= \"[REDACTED]\"\n");
                continue;
            }
            if let Some((lhs, _)) = line.split_once(':') {
                out.push_str(lhs);
                out.push_str(": \"[REDACTED]\"\n");
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_secrets_for_export_masks_tokens_and_passwords() {
        let raw = "port = 41900\napi_token = \"ghp_secret123\"\nAuthorization: Bearer xyz\n";
        let redacted = redact_secrets_for_export(raw);
        assert!(redacted.contains("port = 41900"));
        assert!(!redacted.contains("ghp_secret123"));
        assert!(!redacted.contains("Bearer xyz"));
        assert!(redacted.contains("[REDACTED]"));
    }
}
