use anyhow::Result;
use std::path::Path;
use waystone_core::{waystone_data_dir, AppConfig, AuthMode, Database, PluginManifest, PluginRuntime};
use waystone_skills::parse_skill_markdown;

struct EmbeddedSkill {
    plugin_id: &'static str,
    owner: &'static str,
    rel_dir: &'static str,
    source_url: &'static str,
    markdown: &'static str,
}

const BUNDLED_SKILLS: &[EmbeddedSkill] = &[
    EmbeddedSkill {
        plugin_id: "playwright",
        owner: "microsoft",
        rel_dir: "playwright-cli",
        source_url: "https://raw.githubusercontent.com/microsoft/playwright-cli/main/skills/playwright-cli/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/playwright/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "cloudflare-docs",
        owner: "cloudflare",
        rel_dir: "agents-sdk",
        source_url: "https://raw.githubusercontent.com/cloudflare/skills/main/skills/agents-sdk/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/cloudflare-docs/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "github",
        owner: "github",
        rel_dir: "issue-backlog-triage",
        source_url: "https://raw.githubusercontent.com/github/github-mcp-server/main/pkg/skills/catalog/skills/issue-backlog-triage/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/github/issue-backlog-triage/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "github",
        owner: "github",
        rel_dir: "codebase-exploration",
        source_url: "https://raw.githubusercontent.com/github/github-mcp-server/main/pkg/skills/catalog/skills/codebase-exploration/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/github/codebase-exploration/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "chrome-devtools",
        owner: "ChromeDevTools",
        rel_dir: "chrome-devtools",
        source_url: "https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/skills/chrome-devtools/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/chrome-devtools/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "cloudflare",
        owner: "cloudflare",
        rel_dir: "cloudflare",
        source_url: "https://raw.githubusercontent.com/cloudflare/skills/main/skills/cloudflare/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/cloudflare/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "stripe",
        owner: "stripe",
        rel_dir: "stripe-best-practices",
        source_url: "https://raw.githubusercontent.com/stripe/ai/main/providers/agent-plugins/plugin/skills/stripe-best-practices/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/stripe/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "extension-to-functions-codebase",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/extension-to-functions-codebase/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/extension-to-functions-codebase/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-ai-logic-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-ai-logic-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-ai-logic-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-analytics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-analytics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-analytics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-app-hosting-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-app-hosting-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-app-hosting-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-auth-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-auth-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-auth-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-crashlytics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-crashlytics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-crashlytics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-data-connect-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-data-connect-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-data-connect-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-firestore",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-firestore/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-firestore/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-hosting-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-hosting-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-hosting-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-remote-config-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-remote-config-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-remote-config-basics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-security-rules-auditor",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-security-rules-auditor/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-security-rules-auditor/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firebase-ssr",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-ssr/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firebase-ssr/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "firestore-rules-creation",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firestore-rules-creation/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/firestore-rules-creation/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        owner: "firebase",
        rel_dir: "xcode-project-setup",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/xcode-project-setup/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/xcode-project-setup/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "figma",
        owner: "figma",
        rel_dir: "figma-design-to-code",
        source_url: "https://raw.githubusercontent.com/figma/mcp-server-guide/main/skills-figquery/figma-design-to-code/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/figma/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "gemini-api-docs",
        owner: "google-gemini",
        rel_dir: "gemini-api-dev",
        source_url: "https://raw.githubusercontent.com/google-gemini/gemini-skills/main/skills/gemini-api-dev/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/gemini-api-docs/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "mongodb-atlas",
        owner: "mongodb",
        rel_dir: "mongodb-natural-language-querying",
        source_url: "https://raw.githubusercontent.com/mongodb/agent-skills/main/plugins/mongodb-atlas/skills/mongodb-natural-language-querying/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/mongodb-atlas/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-gmail",
        owner: "googleworkspace",
        rel_dir: "gws-gmail",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-gmail/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-gmail/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-drive",
        owner: "googleworkspace",
        rel_dir: "gws-drive",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-drive/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-drive/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-docs",
        owner: "googleworkspace",
        rel_dir: "gws-docs",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-docs/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-docs/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-sheets",
        owner: "googleworkspace",
        rel_dir: "gws-sheets",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-sheets/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-sheets/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-slides",
        owner: "googleworkspace",
        rel_dir: "gws-slides",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-slides/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-slides/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-calendar",
        owner: "googleworkspace",
        rel_dir: "gws-calendar",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-calendar/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-calendar/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-chat",
        owner: "googleworkspace",
        rel_dir: "gws-chat",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-chat/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-chat/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-tasks",
        owner: "googleworkspace",
        rel_dir: "gws-tasks",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-tasks/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-tasks/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "google-people",
        owner: "googleworkspace",
        rel_dir: "gws-people",
        source_url: "https://raw.githubusercontent.com/googleworkspace/cli/main/skills/gws-people/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/google-people/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "anthropic-docs",
        owner: "anthropics",
        rel_dir: "claude-api",
        source_url: "https://raw.githubusercontent.com/anthropics/skills/main/skills/claude-api/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/anthropic-docs/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "atlassian",
        owner: "atlassian",
        rel_dir: "atlassian-mcp-code-search",
        source_url: "https://raw.githubusercontent.com/atlassian/atlassian-mcp-server/main/skills/atlassian-mcp-code-search/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/atlassian/SKILL.md"),
    },
];

pub const GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID: &str =
    "1054515043691-b182c3l9ujj142mpjfjjgsbmn0dtdgev.apps.googleusercontent.com";
pub const GOOGLE_WORKSPACE_TOKEN_RELAY_URL: &str = "https://gcloudauth.prism6.com/oauth/token";

fn google_workspace_plugin(
    id: &str,
    name: &str,
    description: &str,
    url: &str,
    scopes: &[&str],
    bundled_skill: &str,
    extra_note: Option<&str>,
) -> PluginManifest {
    let mut instr = "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + encrypted local vault; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".to_string();
    if let Some(note) = extra_note {
        instr.push('\n');
        instr.push_str(note);
    }
    PluginManifest {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        category: "Workspace".into(),
        runtime: PluginRuntime::RemoteHttp {
            url: url.into(),
            auth_mode: AuthMode::OAuth2 {
                scopes: scopes.iter().map(|s| (*s).into()).collect(),
                client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
            },
        },
        default_enabled: false,
        custom: false,
        bundled_skill_names: vec![bundled_skill.into()],
        setup_instructions: Some(instr),
        setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
        source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
        secret_required: false,
    }
}

/// Returns the curated catalog of official MCP servers.
pub fn default_plugins() -> Vec<PluginManifest> {
    vec![
        PluginManifest {
            id: "playwright".into(),
            name: "Playwright".into(),
            description: "Automated Chromium/Edge driving, DOM snapshots, and E2E testing (npx).".into(),
            category: "Browser".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@playwright/mcp@latest".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["microsoft/playwright-cli".into()],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://playwright.dev/docs/getting-started-mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "git".into(),
            name: "Git".into(),
            description: "Official Python uvx Git server for status, commit logs, and diffs.".into(),
            category: "VCS".into(),
            runtime: PluginRuntime::Stdio {
                command: "uvx".into(),
                args: vec!["mcp-server-git".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/modelcontextprotocol/servers/tree/main/src/git".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "cloudflare-docs".into(),
            name: "Cloudflare Docs".into(),
            description: "Official Cloudflare developer documentation remote Streamable HTTP MCP.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://docs.mcp.cloudflare.com/mcp".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["cloudflare/agents-sdk".into()],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/cloudflare/mcp-server-cloudflare".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "github".into(),
            name: "GitHub".into(),
            description: "Official GitHub MCP for PRs, issues, repositories, and Actions.".into(),
            category: "VCS".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://api.githubcopilot.com/mcp/".into(),
                auth_mode: AuthMode::BearerSecret {
                    secret_key: "GITHUB_PAT".into(),
                    hint: "GitHub Personal Access Token (PAT)".into(),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![
                "github/issue-backlog-triage".into(),
                "github/codebase-exploration".into(),
            ],
            setup_instructions: Some(
                "1. Open GitHub > Settings > Developer settings > Personal access tokens (Fine-grained or Classic).\n2. Fine-grained PAT: grant Contents, Issues, and Pull Requests (Read & write) on your target repositories. Classic PAT: select repo (plus workflow / read:org if needed).\n3. Generate the token and paste it into GITHUB_PAT below (encrypted via Windows DPAPI).".into(),
            ),
            setup_url: Some("https://github.com/settings/tokens".into()),
            source_url: Some("https://github.com/github/github-mcp-server".into()),
            secret_required: true,
        },
        PluginManifest {
            id: "chrome-devtools".into(),
            name: "Chrome DevTools".into(),
            description: "Inspect live Chrome tabs, console logs, network requests, CSS, and Lighthouse audits.".into(),
            category: "Browser".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "chrome-devtools-mcp@latest".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["ChromeDevTools/chrome-devtools".into()],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/ChromeDevTools/chrome-devtools-mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "cloudflare".into(),
            name: "Cloudflare".into(),
            description: "Manage Cloudflare Workers, KV, D1, R2, and DNS via Cloudflare's remote OAuth MCP.".into(),
            category: "Cloud".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.cloudflare.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["cloudflare/cloudflare".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://developers.cloudflare.com/agents/model-context-protocol/".into()),
            source_url: Some("https://developers.cloudflare.com/agents/model-context-protocol/".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "stripe".into(),
            name: "Stripe".into(),
            description: "Manage Stripe customers, products, invoices, subscriptions, and payment links.".into(),
            category: "Payments".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.stripe.com".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["stripe/stripe-best-practices".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.\nNote: Stripe OAuth sessions expire after 14 days; click Reconnect when prompted.".into(),
            ),
            setup_url: Some("https://docs.stripe.com/mcp".into()),
            source_url: Some("https://docs.stripe.com/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "firebase".into(),
            name: "Firebase".into(),
            description: "Official Firebase MCP for Firestore, Auth, Realtime Database, Hosting, Cloud Messaging, Security Rules, and Crashlytics (npx).".into(),
            category: "Cloud".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "firebase-tools@latest".into(), "mcp".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![
                "Google LLC/extension-to-functions-codebase".into(),
                "Google LLC/firebase-ai-logic-basics".into(),
                "Google LLC/firebase-analytics".into(),
                "Google LLC/firebase-app-hosting-basics".into(),
                "Google LLC/firebase-auth-basics".into(),
                "Google LLC/firebase-basics".into(),
                "Google LLC/firebase-crashlytics".into(),
                "Google LLC/firebase-data-connect".into(),
                "Google LLC/firebase-firestore".into(),
                "Google LLC/firebase-hosting-basics".into(),
                "Google LLC/firebase-remote-config-basics".into(),
                "Google LLC/firebase-security-rules-auditor".into(),
                "Google LLC/firebase-ssr".into(),
                "Google LLC/firestore-rules-creation".into(),
                "Google LLC/xcode-project-setup".into(),
            ],
            setup_instructions: Some(
                "Uses your local Firebase CLI authentication (no API key required):\n1. Run `npx -y firebase-tools@latest login` in terminal (or invoke the `firebase_login` MCP tool) to complete Google sign-in.\n2. Enable this server and click Refresh Tools.\n3. Optional CLI flags in config.toml: --dir <project_path>, --only firestore,auth.".into(),
            ),
            setup_url: Some("https://firebase.google.com/docs/ai-assistance/mcp-server".into()),
            source_url: Some("https://firebase.google.com/docs/ai-assistance/mcp-server".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "figma".into(),
            name: "Figma".into(),
            description: "Inspect Figma frames, design tokens, and Code Connect via Figma's remote OAuth MCP.".into(),
            category: "Design".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.figma.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["figma/figma-design-to-code".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://developers.figma.com/docs/figma-mcp-server/".into()),
            source_url: Some("https://developers.figma.com/docs/figma-mcp-server/".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "gemini-api-docs".into(),
            name: "Gemini API Docs".into(),
            description: "Official Gemini API documentation remote MCP server for models and SDKs.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://gemini-api-docs-mcp.dev".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["google-gemini/gemini-api-dev".into()],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://ai.google.dev/gemini-api/docs/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-developer-knowledge".into(),
            name: "Google Developer Knowledge".into(),
            description: "Official Google Developer Knowledge remote MCP server for searching and retrieving Google Cloud, Android, Firebase, and Flutter docs as Markdown.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://developerknowledge.googleapis.com/mcp".into(),
                auth_mode: AuthMode::HeaderSecret {
                    header_name: "X-Goog-Api-Key".into(),
                    secret_key: "GOOGLE_DEV_KNOWLEDGE_API_KEY".into(),
                    hint: "Google Cloud API Key (X-Goog-Api-Key)".into(),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "1. In Google Cloud Console, enable the Developer Knowledge API (`developerknowledge.googleapis.com`) on your project.\n2. Open APIs & Services > Credentials and create an API key (optionally restrict it to Developer Knowledge API).\n3. Paste the API key below (sent cleanly via the `X-Goog-Api-Key` header and encrypted with Windows DPAPI).".into(),
            ),
            setup_url: Some("https://console.cloud.google.com/apis/credentials".into()),
            source_url: Some("https://developers.google.com/knowledge/mcp-sdk".into()),
            secret_required: true,
        },
        PluginManifest {
            id: "mongodb-atlas".into(),
            name: "MongoDB Atlas".into(),
            description: "Inspect MongoDB collections, schemas, and run queries via MongoDB MCP (npx).".into(),
            category: "Database".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "mongodb-mcp-server@latest".into()],
                env_keys: vec!["MDB_MCP_CONNECTION_STRING".into()],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["mongodb/mongodb-natural-language-querying".into()],
            setup_instructions: Some(
                "1. Open MongoDB Atlas > Database > Connect > Drivers (or use your local MongoDB URI).\n2. Copy the URI: mongodb+srv://<user>:<password>@<cluster>.mongodb.net/<db>?retryWrites=true&w=majority (or mongodb://127.0.0.1:27017/<db>).\n3. Paste it into MDB_MCP_CONNECTION_STRING below (encrypted via Windows DPAPI; passed via environment variable, never CLI args).".into(),
            ),
            setup_url: Some("https://cloud.mongodb.com".into()),
            source_url: Some("https://github.com/mongodb-js/mongodb-mcp-server".into()),
            secret_required: true,
        },
        // =====================================================================
        // GOOGLE WORKSPACE OFFICIAL REMOTE MCP SERVERS
        // =====================================================================
        google_workspace_plugin(
            "google-gmail",
            "Gmail",
            "Official Google Gmail remote MCP server for searching, reading, labeling, drafting, replying, forwarding, and sending emails.",
            "https://gmailmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/gmail.readonly",
                "https://www.googleapis.com/auth/gmail.compose",
                "https://www.googleapis.com/auth/gmail.modify",
            ],
            "googleworkspace/gws-gmail",
            None,
        ),
        google_workspace_plugin(
            "google-drive",
            "Google Drive",
            "Official Google Drive remote MCP server for searching files, reading metadata, and organizing folders.",
            "https://drivemcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/drive.readonly",
                "https://www.googleapis.com/auth/drive.file",
            ],
            "googleworkspace/gws-drive",
            None,
        ),
        google_workspace_plugin(
            "google-docs",
            "Google Docs",
            "Official Google Docs remote MCP server for reading, creating, and editing documents.",
            "https://docsmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/drive.readonly",
                "https://www.googleapis.com/auth/drive.file",
                "https://www.googleapis.com/auth/documents.readonly",
                "https://www.googleapis.com/auth/documents",
            ],
            "googleworkspace/gws-docs",
            None,
        ),
        google_workspace_plugin(
            "google-sheets",
            "Google Sheets",
            "Official Google Sheets remote MCP server for reading ranges, updating cells, and appending spreadsheet rows.",
            "https://sheetsmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/drive.readonly",
                "https://www.googleapis.com/auth/drive.file",
                "https://www.googleapis.com/auth/spreadsheets.readonly",
                "https://www.googleapis.com/auth/spreadsheets",
            ],
            "googleworkspace/gws-sheets",
            None,
        ),
        google_workspace_plugin(
            "google-slides",
            "Google Slides",
            "Official Google Slides remote MCP server for inspecting presentations, speaker notes, and slide edits.",
            "https://slidesmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/drive.readonly",
                "https://www.googleapis.com/auth/drive.file",
                "https://www.googleapis.com/auth/presentations.readonly",
                "https://www.googleapis.com/auth/presentations",
            ],
            "googleworkspace/gws-slides",
            None,
        ),
        google_workspace_plugin(
            "google-calendar",
            "Google Calendar",
            "Official Google Calendar remote MCP server for availability checks, events, and scheduling meetings.",
            "https://calendarmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
                "https://www.googleapis.com/auth/calendar.events.freebusy",
                "https://www.googleapis.com/auth/calendar.events.readonly",
                "https://www.googleapis.com/auth/calendar.events",
            ],
            "googleworkspace/gws-calendar",
            None,
        ),
        google_workspace_plugin(
            "google-chat",
            "Google Chat",
            "Official Google Chat remote MCP server for spaces, thread search, memberships, and sending messages.",
            "https://chatmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/chat.spaces.readonly",
                "https://www.googleapis.com/auth/chat.memberships.readonly",
                "https://www.googleapis.com/auth/chat.messages.readonly",
                "https://www.googleapis.com/auth/chat.messages.create",
                "https://www.googleapis.com/auth/chat.users.readstate",
                "https://www.googleapis.com/auth/chat.users.spacesettings",
            ],
            "googleworkspace/gws-chat",
            Some("Note: For write operations (sending messages), also configure the Chat app in Google Cloud Console > Google Chat API > Configuration."),
        ),
        google_workspace_plugin(
            "google-tasks",
            "Google Tasks",
            "Official Google Tasks remote MCP server for managing task lists, due dates, and action items.",
            "https://tasksmcp.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/tasks.readonly",
                "https://www.googleapis.com/auth/tasks",
            ],
            "googleworkspace/gws-tasks",
            None,
        ),
        google_workspace_plugin(
            "google-people",
            "Google People",
            "Official Google People remote MCP server for Workspace directory profiles and read-only contacts.",
            "https://people.googleapis.com/mcp/v1",
            &[
                "https://www.googleapis.com/auth/directory.readonly",
                "https://www.googleapis.com/auth/userinfo.profile",
                "https://www.googleapis.com/auth/contacts.readonly",
            ],
            "googleworkspace/gws-people",
            None,
        ),
        // =====================================================================
        // GITLAB & VERIFIED REMOTE ECOSYSTEM MCP SERVERS
        // =====================================================================
        PluginManifest {
            id: "gitlab".into(),
            name: "GitLab".into(),
            description: "Official GitLab remote MCP server for repositories, issues, merge requests, and CI pipelines.".into(),
            category: "VCS".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://gitlab.com/api/v4/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec!["mcp".into()],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize GitLab.com via OAuth 2.0 Dynamic Client Registration (mcp scope). Optionally enter a pre-registered OAuth Client ID/Secret or fine-grained PAT with MCP Execute permission below. For GitLab Self-Managed, add https://<host>/api/v4/mcp via '+ Add Custom Server'.".into(),
            ),
            setup_url: Some("https://docs.gitlab.com/user/model_context_protocol/mcp_server/".into()),
            source_url: Some("https://docs.gitlab.com/user/model_context_protocol/mcp_server/".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "anthropic-docs".into(),
            name: "Anthropic Docs".into(),
            description: "Official Anthropic developer documentation remote MCP server for Messages API, tool use, and MCP specs.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://platform.claude.com/docs/mcp".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["anthropics/claude-api".into()],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://platform.claude.com/docs/en/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "atlassian".into(),
            name: "Atlassian".into(),
            description: "Official Atlassian remote OAuth MCP server for Jira issues, projects, and Confluence pages.".into(),
            category: "Productivity".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.atlassian.com/v1/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["atlassian/atlassian-mcp-code-search".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted). Optionally configure a custom OAuth client or API token below.".into(),
            ),
            setup_url: Some("https://support.atlassian.com/rovo/docs/getting-started-with-the-atlassian-remote-mcp-server/".into()),
            source_url: Some("https://support.atlassian.com/rovo/docs/getting-started-with-the-atlassian-remote-mcp-server/".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "paypal".into(),
            name: "PayPal".into(),
            description: "Official PayPal remote OAuth MCP server for orders, invoices, and commerce workflows.".into(),
            category: "Payments".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.paypal.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize PayPal via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted).".into(),
            ),
            setup_url: Some("https://mcp.paypal.com/".into()),
            source_url: Some("https://mcp.paypal.com/".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "square".into(),
            name: "Square".into(),
            description: "Official Square remote OAuth MCP server for locations, catalog items, orders, and payments.".into(),
            category: "Payments".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.squareup.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize Square via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted).".into(),
            ),
            setup_url: Some("https://developer.squareup.com/docs/mcp".into()),
            source_url: Some("https://developer.squareup.com/docs/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "gflow".into(),
            name: "Google Flow (gflow)".into(),
            description: "Google Flow (gflow-cli) MCP server for generating images, videos, and multi-scene movies via Veo and Imagen models.".into(),
            category: "Media".into(),
            runtime: PluginRuntime::Stdio {
                command: "gflow".into(),
                args: vec!["mcp".into(), "run".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "1. Install gflow-cli (https://github.com/ffroliva/gflow-cli) so `gflow` is available on PATH or in `~/.local/bin`.\n2. Authenticate your Google Flow session with `gflow auth login`.\n3. Enable this plugin in Waystone — it launches `gflow mcp run` over stdio.".into(),
            ),
            setup_url: Some("https://github.com/ffroliva/gflow-cli".into()),
            source_url: Some("https://github.com/ffroliva/gflow-cli".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "desktop-pilot".into(),
            name: "Desktop Pilot".into(),
            description: "Native built-in Computer Use plugin (25 tools across Windows, macOS, and Linux) for desktop automation: inspect multi-monitor displays, capture full-desktop, per-display, zoomed-region, or private-app screenshots (`capture_screen`), list apps and windows (with elevation detection), inspect accessibility trees with incremental diffs (`diff_only`), Set-of-Mark overlays (`som_overlay`), native WinRT/Tesseract OCR, Windows Graphics Capture, Wayland `grim`/`ydotool`, hit-testing (`element_at_point`), O(1) focus (`get_focused_element`), query UI elements, wait for UI settle, move/resize/manage windows, draw non-activating Guide Mode overlays (`annotate_screen`), and perform clicks (including `ocr_text`), hover, scrolling, smooth/element dragging, typing (`clear_first`/`submit`/`paste`), keyboard shortcuts, verified value updates, clipboard, and smart `batch_actions`.".into(),
            category: "Desktop".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Runs natively inside Waystone with zero extra processes or idle RAM.\n- Use `search_tools` (plugin: `desktop-pilot`) and `call_tool` to inspect displays/apps/windows and automate UI.\n- Coordinate spaces: `window` (default), `normalized` (0..=1000 window-relative), `screenshot`, and `screen` (physical virtual-desktop pixels, may include negative x/y, NOT logical DIPs).\n- Works with Waystone Read-Only Safe Mode (allows observation, `capture_screen`, and `annotate_screen` Guide Mode; blocks click/hover/type/key/scroll/drag/set_value/focus_window/move_window/batch_actions).\n- Global Physical Input & Shortcuts is enabled by default for foreground focus, coordinate/fallback clicks, and shortcuts (e.g. Ctrl+L). Toggle it live below or set `WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=0` to disable.\n- Optional Deterministic Safety Gate (`WAYSTONE_DESKTOP_SAFETY_GATE=1`, off by default) blocks obfuscated destructive shell commands and requires `confirm: true` on risky targets/shortcuts.\n- On macOS, grant Accessibility and Screen Recording permissions to Waystone.".into(),
            ),
            setup_url: Some("https://github.com/ifuryst/open-computer-use".into()),
            source_url: Some("https://github.com/ifuryst/open-computer-use".into()),
            secret_required: false,
        },
    ]
}

/// Syncs verified external official `SKILL.md` playbooks into Waystone's plugins folder and SQLite.
/// Legacy Waystone-repo placeholder skills and removed catalog skills are pruned automatically.
pub fn sync_bundled_plugin_skills(db: &Database, config: &AppConfig, manifests: &[PluginManifest]) -> Result<()> {
    let base_dir = waystone_data_dir().join("plugins");
    sync_bundled_plugin_skills_in_dir(db, config, manifests, &base_dir)
}

pub fn sync_bundled_plugin_skills_in_dir(
    db: &Database,
    config: &AppConfig,
    manifests: &[PluginManifest],
    base_dir: &Path,
) -> Result<()> {
    let _ = db.prune_legacy_waystone_skills();
    let mut keep_qnames = Vec::with_capacity(BUNDLED_SKILLS.len());

    for item in BUNDLED_SKILLS {
        let plugin_enabled = manifests
            .iter()
            .find(|m| m.id == item.plugin_id)
            .map(|m| config.is_plugin_enabled(&m.id, m.default_enabled))
            .unwrap_or(false);

        let skill_dir = base_dir.join(item.plugin_id).join("skills").join(item.rel_dir);
        let skill_file = skill_dir.join("SKILL.md");
        let _ = std::fs::create_dir_all(&skill_dir);
        if std::fs::read_to_string(&skill_file).ok().as_deref() != Some(item.markdown) {
            let _ = std::fs::write(&skill_file, item.markdown);
        }

        let effective_md = std::fs::read_to_string(&skill_file)
            .ok()
            .unwrap_or_else(|| item.markdown.to_string());

        let mut entry = parse_skill_markdown(
            &effective_md,
            item.rel_dir,
            item.owner,
            "plugin:external",
            Some(skill_file.to_string_lossy().into_owned()),
            Some(item.plugin_id.to_string()),
            plugin_enabled,
            Some(effective_md.clone()),
        )?;
        // A `true` override never enables a skill whose plugin is disabled.
        entry.available = plugin_enabled && config.skill_override(&entry.qualified_name) == Some(true);
        entry.source_url = Some(item.source_url.to_string());
        keep_qnames.push(entry.qualified_name.clone());
        db.upsert_skill(&entry)?;
    }
    let _ = db.remove_skills_by_source_not_in("plugin:external", &keep_qnames);
    let enabled_ids: Vec<String> = manifests
        .iter()
        .filter(|m| config.is_plugin_enabled(&m.id, m.default_enabled))
        .map(|m| m.id.clone())
        .collect();
    let _ = db.apply_skill_overrides_for_enabled_plugins(&config.skill_overrides, &enabled_ids);
    db.bump_catalog_revision(None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_skills_have_no_waystone_repo_urls_and_match_manifests() {
        assert_eq!(BUNDLED_SKILLS.len(), 36);
        let plugins = default_plugins();
        let mut parsed_names = std::collections::HashSet::new();

        for item in BUNDLED_SKILLS {
            assert_ne!(item.owner, "waystone");
            assert!(item.source_url.starts_with("https://raw.githubusercontent.com/"));
            assert!(
                !item.source_url.to_ascii_lowercase().contains("paulwongkwan/waystone"),
                "Skill `{}` still points to Waystone repo",
                item.rel_dir
            );
            let parsed = parse_skill_markdown(
                item.markdown,
                item.rel_dir,
                item.owner,
                "plugin:external",
                None,
                Some(item.plugin_id.to_string()),
                true,
                None,
            )
            .unwrap();
            assert_ne!(parsed.owner, "waystone");
            parsed_names.insert((item.plugin_id, parsed.qualified_name));
        }

        for m in plugins {
            for bname in &m.bundled_skill_names {
                assert!(
                    parsed_names.contains(&(m.id.as_str(), bname.clone())),
                    "Manifest `{}` references missing external skill `{bname}`",
                    m.id
                );
            }
        }
    }

    #[test]
    fn catalog_plugins_have_icons_clean_names_and_token_instructions() {
        let icons_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/plugin-icons");
        let plugins = default_plugins();
        assert_eq!(plugins.len(), 28);

        for m in plugins {
            // Clean names: never embed third-party agent names in default catalog display names
            for forbidden in ["Antigravity", "Claude", "Cursor", "Codex", "Copilot"] {
                assert!(
                    !m.name.contains(forbidden),
                    "Plugin `{}` name `{}` contains forbidden agent name `{forbidden}`",
                    m.id,
                    m.name
                );
            }

            // Every plugin must have an official SVG or PNG icon asset and verified source_url
            let svg = icons_dir.join(format!("{}.svg", m.id));
            let png = icons_dir.join(format!("{}.png", m.id));
            assert!(
                svg.exists() || png.exists(),
                "Plugin `{}` is missing an official icon in {}",
                m.id,
                icons_dir.display()
            );
            assert!(
                m.source_url
                    .as_deref()
                    .map(|s| s.starts_with("https://"))
                    .unwrap_or(false),
                "Plugin `{}` is missing an https:// source_url",
                m.id
            );

            // Google Workspace servers must target full `/mcp/v1` endpoints rather than `/mcp/v1self`.
            if let PluginRuntime::RemoteHttp { ref url, .. } = m.runtime {
                assert!(
                    !url.ends_with("/mcp/v1self"),
                    "Plugin `{}` still targets restricted `/mcp/v1self`: {url}",
                    m.id
                );
            }

            // Any plugin requiring/accepting tokens, secrets, or OAuth must provide clear docs
            let needs_auth_docs = match &m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode:
                        AuthMode::BearerSecret { .. }
                        | AuthMode::HeaderSecret { .. }
                        | AuthMode::OAuth2 { .. },
                    ..
                } => true,
                PluginRuntime::Stdio { env_keys, .. } => !env_keys.is_empty(),
                _ => false,
            };
            if needs_auth_docs {
                assert!(
                    m.setup_instructions
                        .as_deref()
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false),
                    "Plugin `{}` accepts auth/token/env but has empty setup_instructions",
                    m.id
                );
                assert!(
                    m.setup_url
                        .as_deref()
                        .map(|s| s.starts_with("https://"))
                        .unwrap_or(false),
                    "Plugin `{}` accepts auth/token/env but has missing/invalid setup_url",
                    m.id
                );
            }
        }
    }

    #[test]
    fn sync_bundled_plugin_skills_preserves_disabled_override_on_resync() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let manifests = default_plugins();
        let mut cfg = AppConfig::default();
        cfg.plugins.entry("stripe".into()).or_default().enabled = true;
        cfg.skill_overrides
            .insert("stripe/stripe-best-practices".into(), false);

        sync_bundled_plugin_skills_in_dir(&db, &cfg, &manifests, tmp.path()).unwrap();

        let cat = waystone_skills::SkillCatalog::new(db.clone());
        let first = cat
            .get_skill("stripe/stripe-best-practices", false, false)
            .unwrap()
            .unwrap();
        assert!(!first.available);

        // Even if override map is cleared later, resyncing an existing row keeps DB availability
        let mut cfg_without_override = cfg.clone();
        cfg_without_override.skill_overrides.clear();
        sync_bundled_plugin_skills_in_dir(&db, &cfg_without_override, &manifests, tmp.path())
            .unwrap();

        let after = cat
            .get_skill("stripe/stripe-best-practices", false, false)
            .unwrap()
            .unwrap();
        assert!(!after.available);
    }
}
