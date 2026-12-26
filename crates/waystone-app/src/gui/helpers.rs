use waystone_core::AgentKind;

use crate::gui::WaystoneWindow;

pub fn set_banner(w: &WaystoneWindow, is_err: bool, msg: impl Into<String>) {
    let text = msg.into();
    if is_err {
        crate::logging::append_error_log("gui", &text);
    }
    w.set_banner_is_error(is_err);
    w.set_status_banner(text.into());
}

pub fn parse_agent_kind(id: &str) -> Option<AgentKind> {
    match id.trim().to_ascii_lowercase().as_str() {
        "claude-code" | "claude_code" => Some(AgentKind::ClaudeCode),
        "claude-desktop" | "claude_desktop" => Some(AgentKind::ClaudeDesktop),
        "vs-code" | "vscode" | "vs_code" => Some(AgentKind::VsCode),
        "cursor" => Some(AgentKind::Cursor),
        "windsurf" => Some(AgentKind::Windsurf),
        "gemini-cli" | "gemini_cli" => Some(AgentKind::GeminiCli),
        "antigravity" => Some(AgentKind::Antigravity),
        "codex" => Some(AgentKind::Codex),
        "cline" => Some(AgentKind::Cline),
        "zed" => Some(AgentKind::Zed),
        "opencode" | "open-code" | "open_code" => Some(AgentKind::OpenCode),
        "qwen-code" | "qwen_code" => Some(AgentKind::QwenCode),
        "copilot-cli" | "copilot_cli" => Some(AgentKind::CopilotCli),
        "roo-code" | "roo_code" => Some(AgentKind::RooCode),
        "kiro" => Some(AgentKind::Kiro),
        "amp" => Some(AgentKind::Amp),
        "lm-studio" | "lmstudio" | "lm_studio" => Some(AgentKind::LmStudio),
        "freebuff-cli" | "freebuff_cli" => Some(AgentKind::FreebuffCli),
        "freebuff-desktop" | "freebuff_desktop" => Some(AgentKind::FreebuffDesktop),
        "hermes" => Some(AgentKind::Hermes),
        "pi-agent" | "pi_agent" => Some(AgentKind::PiAgent),
        _ => None,
    }
}

/// Shell-like argument splitter that respects single and double quotes without mangling Windows backslashes.
pub fn split_command_args(raw: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' && chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None => {
                if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_token = true;
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
    }

    if let Some(q) = quote {
        return Err(format!("Unclosed {q} quote in arguments"));
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

fn is_sensitive_key(lhs: &str) -> bool {
    let low = lhs.to_ascii_lowercase();
    low.contains("token")
        || low.contains("secret")
        || low.contains("password")
        || low.contains("passwd")
        || low.contains("api_key")
        || low.contains("apikey")
        || low.contains("api-key")
        || low.contains("x-api-key")
        || low.contains("private_key")
        || low.contains("private-key")
        || low.contains("cookie")
        || low.contains("credential")
        || low.contains("authorization")
        || low.contains("bearer")
}

fn is_non_string_structured_value(val: &str) -> bool {
    let t = val.trim().trim_end_matches(',').trim();
    if t.is_empty() {
        return false;
    }
    matches!(t, "true" | "false" | "null")
        || t.starts_with('[')
        || t.starts_with('{')
        || t.parse::<i64>().is_ok()
        || t.parse::<f64>().is_ok()
}

pub fn redact_secrets_for_export(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') || trimmed.starts_with('#') {
            out.push_str(&crate::logging::redact_inline_secrets(line));
            out.push('\n');
            continue;
        }

        if let Some((lhs, rhs)) = line.split_once('=') {
            if is_sensitive_key(lhs) && !is_non_string_structured_value(rhs) {
                out.push_str(lhs);
                out.push_str("= \"[REDACTED]\"\n");
                continue;
            }
        } else if let Some(colon_idx) = line.find(':') {
            // Avoid splitting on URL schemes like "https://..."
            let after_colon = &line[colon_idx + 1..];
            if !after_colon.starts_with("//") {
                let lhs = &line[..colon_idx];
                let rhs = after_colon;
                if is_sensitive_key(lhs) && !is_non_string_structured_value(rhs) {
                    out.push_str(lhs);
                    if rhs.trim_end().ends_with(',') {
                        out.push_str(": \"[REDACTED]\",\n");
                    } else {
                        out.push_str(": \"[REDACTED]\"\n");
                    }
                    continue;
                }
            }
        }

        out.push_str(&crate::logging::redact_inline_secrets(line));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agent_kind_round_trips_every_agent_kind_and_aliases() {
        let all = [
            AgentKind::ClaudeCode,
            AgentKind::ClaudeDesktop,
            AgentKind::VsCode,
            AgentKind::Cursor,
            AgentKind::Windsurf,
            AgentKind::GeminiCli,
            AgentKind::Antigravity,
            AgentKind::Codex,
            AgentKind::Cline,
            AgentKind::Zed,
            AgentKind::OpenCode,
            AgentKind::QwenCode,
            AgentKind::CopilotCli,
            AgentKind::RooCode,
            AgentKind::Kiro,
            AgentKind::Amp,
            AgentKind::LmStudio,
            AgentKind::FreebuffCli,
            AgentKind::FreebuffDesktop,
            AgentKind::Hermes,
            AgentKind::PiAgent,
        ];
        for kind in all {
            assert_eq!(
                parse_agent_kind(kind.as_str()),
                Some(kind),
                "AgentKind::as_str() must round-trip for {:?}",
                kind
            );
        }
        // Underscored / legacy aliases
        assert_eq!(parse_agent_kind("claude_code"), Some(AgentKind::ClaudeCode));
        assert_eq!(parse_agent_kind("vscode"), Some(AgentKind::VsCode));
        assert_eq!(parse_agent_kind("lmstudio"), Some(AgentKind::LmStudio));
        assert_eq!(parse_agent_kind("pi_agent"), Some(AgentKind::PiAgent));
        assert_eq!(parse_agent_kind("unknown-agent"), None);
    }

    #[test]
    fn redact_secrets_for_export_masks_tokens_and_preserves_toml_types() {
        let raw = "\
port = 18964
api_token = \"ghp_secret123\"
x-api-key: my_api_secret
private_key = \"-----BEGIN KEY-----\"
cookie: session=abc123
credential = \"topsecret\"
url = \"https://alice:hunter2@example.com/mcp\"
note = \"raw sk-proj12345678 and xoxb-123456-xyz and ya29.a0AfH6SMB123 and github_pat_1234567890\"
Authorization: Bearer xyz
[skill_overrides]
\"owner/token-tool\" = true
\"owner/secret-skill\" = false
";
        let redacted = redact_secrets_for_export(raw);
        assert!(redacted.contains("port = 18964"));
        assert!(!redacted.contains("ghp_secret123"));
        assert!(!redacted.contains("my_api_secret"));
        assert!(!redacted.contains("BEGIN KEY"));
        assert!(!redacted.contains("session=abc123"));
        assert!(!redacted.contains("topsecret"));
        assert!(!redacted.contains("alice:hunter2"));
        assert!(!redacted.contains("sk-proj12345678"));
        assert!(!redacted.contains("xoxb-123456-xyz"));
        assert!(!redacted.contains("ya29.a0AfH6SMB123"));
        assert!(!redacted.contains("github_pat_1234567890"));
        assert!(!redacted.contains("Bearer xyz"));
        assert!(redacted.contains("https://[REDACTED]@example.com/mcp"));
        // Boolean TOML entries must stay booleans, not be rewritten as "[REDACTED]"
        assert!(redacted.contains("\"owner/token-tool\" = true"));
        assert!(redacted.contains("\"owner/secret-skill\" = false"));
    }

    #[test]
    fn split_command_args_handles_quotes_and_windows_paths() {
        let parsed = split_command_args(r#"-y "@scope/pkg" "C:\Program Files\My App\bin" 'single quoted'"#).unwrap();
        assert_eq!(
            parsed,
            vec!["-y", "@scope/pkg", r"C:\Program Files\My App\bin", "single quoted"]
        );
        assert!(split_command_args("unclosed \"quote").is_err());
    }
}
