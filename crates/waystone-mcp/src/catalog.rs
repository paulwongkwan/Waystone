use anyhow::Result;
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
        plugin_id: "context7",
        owner: "upstash",
        rel_dir: "context7-docs",
        source_url: "https://raw.githubusercontent.com/upstash/context7/master/packages/pi/skills/context7-docs/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/context7/SKILL.md"),
    },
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
        plugin_id: "sentry",
        owner: "getsentry",
        rel_dir: "code-review",
        source_url: "https://raw.githubusercontent.com/getsentry/skills/main/skills/code-review/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/sentry/SKILL.md"),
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
        rel_dir: "firebase-basics",
        source_url: "https://raw.githubusercontent.com/firebase/agent-skills/main/skills/firebase-basics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "figma",
        owner: "figma",
        rel_dir: "figma-design-to-code",
        source_url: "https://raw.githubusercontent.com/figma/mcp-server-guide/main/skills-figquery/figma-design-to-code/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/figma/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "supabase",
        owner: "supabase",
        rel_dir: "supabase-postgres-best-practices",
        source_url: "https://raw.githubusercontent.com/supabase/agent-skills/main/skills/supabase-postgres-best-practices/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/supabase/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "netlify",
        owner: "netlify",
        rel_dir: "netlify-config",
        source_url: "https://raw.githubusercontent.com/netlify/context-and-tools/main/skills/netlify-config/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/netlify/SKILL.md"),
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
    EmbeddedSkill {
        plugin_id: "vercel",
        owner: "vercel-labs",
        rel_dir: "deploy-to-vercel",
        source_url: "https://raw.githubusercontent.com/vercel-labs/agent-skills/main/skills/deploy-to-vercel/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/vercel/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "posthog",
        owner: "PostHog",
        rel_dir: "analyzing-funnel-correlation",
        source_url: "https://raw.githubusercontent.com/PostHog/skills/main/skills/omnibus/analyzing-funnel-correlation/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/posthog/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "neon",
        owner: "neondatabase",
        rel_dir: "neon-postgres",
        source_url: "https://raw.githubusercontent.com/neondatabase/agent-skills/main/plugins/antigravity/skills/neon-postgres/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/neon/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "prisma",
        owner: "prisma",
        rel_dir: "prisma-cli",
        source_url: "https://raw.githubusercontent.com/prisma/skills/main/prisma-cli/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/prisma/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "webflow",
        owner: "webflow",
        rel_dir: "site-audit",
        source_url: "https://raw.githubusercontent.com/webflow/webflow-skills/main/plugins/webflow-skills/skills/site-audit/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/webflow/SKILL.md"),
    },
];

pub const GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID: &str =
    "1054515043691-b182c3l9ujj142mpjfjjgsbmn0dtdgev.apps.googleusercontent.com";
pub const GOOGLE_WORKSPACE_TOKEN_RELAY_URL: &str = "https://gcloudauth.prism6.com/oauth/token";

/// Returns the 46 curated official MCP servers for native Windows.
pub fn default_plugins() -> Vec<PluginManifest> {
    vec![
        PluginManifest {
            id: "filesystem".into(),
            name: "Filesystem".into(),
            description: "Safe sandboxed read, list, search, and metadata tools for local Windows directories.".into(),
            category: "Core".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Enter semicolon-separated Windows folders the Filesystem server may access (e.g. C:\\Projects;D:\\Docs). Sensitive paths (Windows, System32, .ssh, .aws, .kube) are always blocked.".into(),
            ),
            setup_url: None,
            source_url: Some("https://github.com/paulwongkwan/Waystone/blob/main/crates/waystone-mcp/src/builtins/filesystem.rs".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "fetch".into(),
            name: "Web Fetch".into(),
            description: "Fetch HTTP/HTTPS pages and convert HTML cleanly into stripped Markdown/text.".into(),
            category: "Web".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/paulwongkwan/Waystone/blob/main/crates/waystone-mcp/src/builtins/fetch.rs".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "time".into(),
            name: "Time & Timezones".into(),
            description: "Current UTC/local clock and IANA timezone conversions.".into(),
            category: "Utilities".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/paulwongkwan/Waystone/blob/main/crates/waystone-mcp/src/builtins/time.rs".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "windows-diagnostics".into(),
            name: "Windows Diagnostics".into(),
            description: "Read-only Windows OS/RAM stats, process list, clipboard text, and port check.".into(),
            category: "Windows".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/paulwongkwan/Waystone/blob/main/crates/waystone-mcp/src/builtins/windiag.rs".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "memory".into(),
            name: "Memory Knowledge Graph".into(),
            description: "Official MCP persistent entity/relation knowledge graph server (npx).".into(),
            category: "Memory".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-memory".into()],
                env_keys: vec!["MEMORY_FILE_PATH".into()],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Optional: set MEMORY_FILE_PATH to a permanent local .jsonl file path (e.g. C:\\Users\\<you>\\Documents\\memory.jsonl) so npx cache clears do not wipe stored entities and relations.".into(),
            ),
            setup_url: Some("https://github.com/modelcontextprotocol/servers/tree/main/src/memory".into()),
            source_url: Some("https://github.com/modelcontextprotocol/servers/tree/main/src/memory".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "sequential-thinking".into(),
            name: "Sequential Thinking".into(),
            description: "Official MCP structured reflective reasoning server (npx).".into(),
            category: "Reasoning".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-sequential-thinking".into(),
                ],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://github.com/modelcontextprotocol/servers/tree/main/src/sequentialthinking".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "context7".into(),
            name: "Context7".into(),
            description: "Up-to-date framework & SDK documentation lookup via Upstash Context7 (npx).".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@upstash/context7-mcp".into()],
                env_keys: vec!["CONTEXT7_API_KEY".into()],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["upstash/context7-docs".into()],
            setup_instructions: Some(
                "Works without an API key. For higher rate limits and private repositories:\n1. Sign in at context7.com/dashboard and create a free API key.\n2. Paste it into CONTEXT7_API_KEY below (encrypted via Windows DPAPI).".into(),
            ),
            setup_url: Some("https://context7.com/dashboard".into()),
            source_url: Some("https://github.com/upstash/context7".into()),
            secret_required: false,
        },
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
            id: "linear".into(),
            name: "Linear".into(),
            description: "Official Linear remote MCP server for issues, cycles, and projects.".into(),
            category: "Productivity".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.linear.app/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec!["read".into(), "write".into()],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://linear.app/docs/mcp".into()),
            source_url: Some("https://linear.app/docs/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "notion".into(),
            name: "Notion".into(),
            description: "Official Notion remote MCP server for pages, wikis, and databases.".into(),
            category: "Productivity".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.notion.com/mcp".into(),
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
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://developers.notion.com/docs/mcp".into()),
            source_url: Some("https://developers.notion.com/guides/mcp/overview".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "sentry".into(),
            name: "Sentry".into(),
            description: "Official Sentry remote MCP server for issue traces and error triage.".into(),
            category: "Observability".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.sentry.dev/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["getsentry/code-review".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://docs.sentry.io/product/sentry-mcp/".into()),
            source_url: Some("https://docs.sentry.io/product/sentry-mcp/".into()),
            secret_required: false,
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
            description: "Official Firebase MCP for Firestore, Auth, Security Rules, and Hosting (npx).".into(),
            category: "Cloud".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "firebase-tools@latest".into(), "mcp".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["Google LLC/firebase-basics".into()],
            setup_instructions: Some(
                "Uses your local Firebase CLI login (no API key required):\n1. Run `npx -y firebase-tools@latest login` once in PowerShell and complete Google sign-in.\n2. Enable this server and click Refresh Tools.".into(),
            ),
            setup_url: Some("https://firebase.google.com/docs/cli".into()),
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
            id: "supabase".into(),
            name: "Supabase".into(),
            description: "Query Supabase Postgres schemas, migrations, RLS policies, and Edge Functions.".into(),
            category: "Database".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.supabase.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["supabase/supabase-postgres-best-practices".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://supabase.com/docs/guides/getting-started/mcp".into()),
            source_url: Some("https://supabase.com/docs/guides/ai-tools/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "netlify".into(),
            name: "Netlify".into(),
            description: "Manage Netlify sites, builds, deploys, and Edge Functions via remote OAuth MCP.".into(),
            category: "Cloud".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.netlify.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["netlify/netlify-config".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://docs.netlify.com/build/build-with-ai/netlify-mcp-server/".into()),
            source_url: Some("https://docs.netlify.com/build/build-with-ai/netlify-mcp-server/".into()),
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
        PluginManifest {
            id: "google-gmail".into(),
            name: "Gmail".into(),
            description: "Official Google Gmail remote MCP server for searching, reading, labeling, and drafting emails.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://gmailmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/gmail.readonly".into(),
                        "https://www.googleapis.com/auth/gmail.compose".into(),
                        "https://www.googleapis.com/auth/gmail.modify".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-gmail".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-drive".into(),
            name: "Google Drive".into(),
            description: "Official Google Drive remote MCP server for searching files, reading metadata, and organizing folders.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://drivemcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/drive.readonly".into(),
                        "https://www.googleapis.com/auth/drive.file".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-drive".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-docs".into(),
            name: "Google Docs".into(),
            description: "Official Google Docs remote MCP server for reading, creating, and editing documents.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://docsmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/drive.readonly".into(),
                        "https://www.googleapis.com/auth/drive.file".into(),
                        "https://www.googleapis.com/auth/documents.readonly".into(),
                        "https://www.googleapis.com/auth/documents".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-docs".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-sheets".into(),
            name: "Google Sheets".into(),
            description: "Official Google Sheets remote MCP server for reading ranges, updating cells, and appending spreadsheet rows.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://sheetsmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/drive.readonly".into(),
                        "https://www.googleapis.com/auth/drive.file".into(),
                        "https://www.googleapis.com/auth/spreadsheets.readonly".into(),
                        "https://www.googleapis.com/auth/spreadsheets".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-sheets".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-slides".into(),
            name: "Google Slides".into(),
            description: "Official Google Slides remote MCP server for inspecting presentations, speaker notes, and slide edits.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://slidesmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/drive.readonly".into(),
                        "https://www.googleapis.com/auth/drive.file".into(),
                        "https://www.googleapis.com/auth/presentations.readonly".into(),
                        "https://www.googleapis.com/auth/presentations".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-slides".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-calendar".into(),
            name: "Google Calendar".into(),
            description: "Official Google Calendar remote MCP server for availability checks, events, and scheduling meetings.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://calendarmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/calendar.calendarlist.readonly".into(),
                        "https://www.googleapis.com/auth/calendar.events.freebusy".into(),
                        "https://www.googleapis.com/auth/calendar.events.readonly".into(),
                        "https://www.googleapis.com/auth/calendar.events".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-calendar".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-chat".into(),
            name: "Google Chat".into(),
            description: "Official Google Chat remote MCP server for spaces, thread search, memberships, and sending messages.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://chatmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/chat.spaces.readonly".into(),
                        "https://www.googleapis.com/auth/chat.memberships.readonly".into(),
                        "https://www.googleapis.com/auth/chat.messages.readonly".into(),
                        "https://www.googleapis.com/auth/chat.messages.create".into(),
                        "https://www.googleapis.com/auth/chat.users.readstate".into(),
                        "https://www.googleapis.com/auth/chat.users.spacesettings".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-chat".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.\nNote: For write operations (sending messages), also configure the Chat app in Google Cloud Console > Google Chat API > Configuration.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-tasks".into(),
            name: "Google Tasks".into(),
            description: "Official Google Tasks remote MCP server for managing task lists, due dates, and action items.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://tasksmcp.googleapis.com/mcp/v1self".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/tasks.readonly".into(),
                        "https://www.googleapis.com/auth/tasks".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-tasks".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "google-people".into(),
            name: "Google People".into(),
            description: "Official Google People remote MCP server for Workspace directory profiles and read-only contacts.".into(),
            category: "Workspace".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://people.googleapis.com/mcp/v1".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![
                        "https://www.googleapis.com/auth/directory.readonly".into(),
                        "https://www.googleapis.com/auth/userinfo.profile".into(),
                        "https://www.googleapis.com/auth/contacts.readonly".into(),
                    ],
                    client_id: Some(GOOGLE_WORKSPACE_DEFAULT_CLIENT_ID.into()),
                    authorization_endpoint: Some("https://accounts.google.com/o/oauth2/v2/auth".into()),
                    token_endpoint: Some(GOOGLE_WORKSPACE_TOKEN_RELAY_URL.into()),
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["googleworkspace/gws-people".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via Waystone's Google OAuth relay (PKCE + Windows DPAPI encrypted; no Client Secret required). Optionally paste your own Google Cloud OAuth Client ID & Client Secret (or client_secret_*.json) below to use your own GCP project instead.".into(),
            ),
            setup_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            source_url: Some("https://developers.google.com/workspace/guides/configure-mcp-servers".into()),
            secret_required: false,
        },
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
            id: "deepwiki".into(),
            name: "DeepWiki".into(),
            description: "Public DeepWiki remote MCP server for exploring GitHub repository wikis and architecture explanations.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.deepwiki.com/mcp".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some("https://docs.devin.ai/work-with-devin/deepwiki-mcp".into()),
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
            id: "vercel".into(),
            name: "Vercel".into(),
            description: "Official Vercel remote OAuth MCP server for projects, deployments, build logs, and domains.".into(),
            category: "Cloud".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.vercel.com".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["vercel/deploy-to-vercel".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize Vercel via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted). Optionally configure a token below as fallback.".into(),
            ),
            setup_url: Some("https://vercel.com/docs/mcp/vercel-mcp".into()),
            source_url: Some("https://vercel.com/docs/agent-resources/vercel-mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "clickup".into(),
            name: "ClickUp".into(),
            description: "Official ClickUp remote OAuth MCP server for tasks, lists, spaces, and docs.".into(),
            category: "Productivity".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.clickup.com/mcp".into(),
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
                "Click 'Sign in with Chrome' to authorize ClickUp via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted). Optionally configure an API token below as fallback.".into(),
            ),
            setup_url: Some("https://developer.clickup.com/docs/connect-an-ai-assistant-to-clickups-mcp-server".into()),
            source_url: Some("https://developer.clickup.com/docs/connect-an-ai-assistant-to-clickups-mcp-server".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "intercom".into(),
            name: "Intercom".into(),
            description: "Official Intercom remote OAuth MCP server for support conversations, contacts, and Help Center.".into(),
            category: "Support".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.intercom.com/mcp".into(),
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
                "Click 'Sign in with Chrome' to authorize Intercom via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted). Optionally configure a bearer token below as fallback.".into(),
            ),
            setup_url: Some("https://developers.intercom.com/docs/guides/mcp".into()),
            source_url: Some("https://developers.intercom.com/docs/guides/mcp".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "posthog".into(),
            name: "PostHog".into(),
            description: "Official PostHog remote OAuth MCP server for product analytics, feature flags, and insights.".into(),
            category: "Observability".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.posthog.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["PostHog/analyzing-funnel-correlation".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize PostHog via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted). Optionally configure a personal API key below as fallback.".into(),
            ),
            setup_url: Some("https://posthog.com/docs/model-context-protocol".into()),
            source_url: Some("https://posthog.com/docs/model-context-protocol".into()),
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
            id: "neon".into(),
            name: "Neon".into(),
            description: "Official Neon remote OAuth MCP server for serverless Postgres projects, branches, and SQL.".into(),
            category: "Database".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.neon.tech/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["neondatabase/neon-postgres".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize Neon via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted). Optionally configure a Neon API key below as fallback.".into(),
            ),
            setup_url: Some("https://neon.com/docs/ai/neon-mcp-server".into()),
            source_url: Some("https://neon.com/docs/ai/neon-mcp-server".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "prisma".into(),
            name: "Prisma".into(),
            description: "Official Prisma remote OAuth MCP server for Prisma Postgres instances, schemas, and queries.".into(),
            category: "Database".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.prisma.io/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["prisma/prisma-cli".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize Prisma via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted).".into(),
            ),
            setup_url: Some("https://www.prisma.io/docs/postgres/integrations/mcp-server".into()),
            source_url: Some("https://www.prisma.io/docs/ai/tools/mcp-server".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "webflow".into(),
            name: "Webflow".into(),
            description: "Official Webflow remote OAuth MCP server for sites, CMS collections, and page workflows.".into(),
            category: "Design".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.webflow.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["webflow/webflow-mcp:site-audit".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize Webflow via OAuth 2.1 Dynamic Client Registration (PKCE + DPAPI encrypted).".into(),
            ),
            setup_url: Some("https://developers.webflow.com/data/docs/ai-tools".into()),
            source_url: Some("https://developers.webflow.com/mcp/reference/overview".into()),
            secret_required: false,
        },
    ]
}

/// Syncs verified external official `SKILL.md` playbooks into `%APPDATA%\Waystone\plugins\...` and SQLite.
/// Legacy Waystone-repo placeholder skills are pruned automatically.
pub fn sync_bundled_plugin_skills(db: &Database, config: &AppConfig, manifests: &[PluginManifest]) -> Result<()> {
    let _ = db.prune_legacy_waystone_skills();
    let base_dir = waystone_data_dir().join("plugins");

    for item in BUNDLED_SKILLS {
        let plugin_enabled = manifests
            .iter()
            .find(|m| m.id == item.plugin_id)
            .map(|m| config.is_plugin_enabled(&m.id, m.default_enabled))
            .unwrap_or(false);

        let skill_dir = base_dir.join(item.plugin_id).join("skills").join(item.rel_dir);
        let skill_file = skill_dir.join("SKILL.md");
        let _ = std::fs::create_dir_all(&skill_dir);
        if !skill_file.exists() {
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
        entry.source_url = Some(item.source_url.to_string());
        db.upsert_skill(&entry)?;
    }
    db.bump_catalog_revision(None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn external_skills_have_no_waystone_repo_urls_and_match_manifests() {
        assert_eq!(BUNDLED_SKILLS.len(), 31);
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
        assert_eq!(plugins.len(), 46);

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
}
