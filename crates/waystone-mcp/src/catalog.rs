use anyhow::Result;
use waystone_core::{waystone_data_dir, AppConfig, AuthMode, Database, PluginManifest, PluginRuntime};
use waystone_skills::parse_skill_markdown;

struct EmbeddedSkill {
    plugin_id: &'static str,
    rel_dir: &'static str,
    repo_rel_path: &'static str,
    markdown: &'static str,
}

const WAYSTONE_RAW_BASE: &str =
    "https://raw.githubusercontent.com/paulwongkwan/Waystone/main/assets/default-plugins";

const BUNDLED_SKILLS: &[EmbeddedSkill] = &[
    EmbeddedSkill {
        plugin_id: "filesystem",
        rel_dir: "safe-workspace-exploration",
        repo_rel_path: "filesystem/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/filesystem/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "fetch",
        rel_dir: "web-doc-research",
        repo_rel_path: "fetch/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/fetch/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "time",
        rel_dir: "timezone-scheduling",
        repo_rel_path: "time/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/time/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "windows-diagnostics",
        rel_dir: "windows-env-triage",
        repo_rel_path: "windows-diagnostics/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/windows-diagnostics/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "memory",
        rel_dir: "knowledge-graph-memory",
        repo_rel_path: "memory/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/memory/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "sequential-thinking",
        rel_dir: "structured-problem-solving",
        repo_rel_path: "sequential-thinking/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/sequential-thinking/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "context7",
        rel_dir: "live-library-docs",
        repo_rel_path: "context7/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/context7/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "playwright",
        rel_dir: "browser-e2e-automation",
        repo_rel_path: "playwright/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/playwright/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "git",
        rel_dir: "git-history-and-diff-review",
        repo_rel_path: "git/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/git/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "cloudflare-docs",
        rel_dir: "cloudflare-docs-lookup",
        repo_rel_path: "cloudflare-docs/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/cloudflare-docs/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "github",
        rel_dir: "github-pr-review",
        repo_rel_path: "github/pr-review/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/github/pr-review/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "github",
        rel_dir: "github-issue-triage",
        repo_rel_path: "github/issue-triage/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/github/issue-triage/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "linear",
        rel_dir: "linear-issue-workflow",
        repo_rel_path: "linear/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/linear/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "notion",
        rel_dir: "notion-knowledge-sync",
        repo_rel_path: "notion/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/notion/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "sentry",
        rel_dir: "sentry-error-triage",
        repo_rel_path: "sentry/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/sentry/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "chrome-devtools",
        rel_dir: "chrome-devtools-debugging",
        repo_rel_path: "chrome-devtools/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/chrome-devtools/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "cloudflare",
        rel_dir: "cloudflare-platform-ops",
        repo_rel_path: "cloudflare/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/cloudflare/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "stripe",
        rel_dir: "stripe-payments-ops",
        repo_rel_path: "stripe/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/stripe/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "firebase",
        rel_dir: "firebase-app-development",
        repo_rel_path: "firebase/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/firebase/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "figma",
        rel_dir: "figma-design-to-code",
        repo_rel_path: "figma/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/figma/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "supabase",
        rel_dir: "supabase-postgres-workflow",
        repo_rel_path: "supabase/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/supabase/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "netlify",
        rel_dir: "netlify-deploy-ops",
        repo_rel_path: "netlify/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/netlify/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "gemini-api-docs",
        rel_dir: "gemini-api-development",
        repo_rel_path: "gemini-api-docs/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/gemini-api-docs/SKILL.md"),
    },
    EmbeddedSkill {
        plugin_id: "mongodb-atlas",
        rel_dir: "mongodb-atlas-queries",
        repo_rel_path: "mongodb-atlas/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/mongodb-atlas/SKILL.md"),
    },
];

/// Returns the 23 verified Docker-MCP-Toolkit-style plugins for native Windows.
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
            bundled_skill_names: vec!["waystone/safe-workspace-exploration".into()],
            setup_instructions: Some(
                "Enter semicolon-separated Windows folders the Filesystem server may access (e.g. C:\\Projects;D:\\Docs). Sensitive paths (Windows, System32, .ssh, .aws, .kube) are always blocked.".into(),
            ),
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/web-doc-research".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/timezone-scheduling".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/windows-env-triage".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/knowledge-graph-memory".into()],
            setup_instructions: Some(
                "Optional: set MEMORY_FILE_PATH to a permanent local .jsonl file path (e.g. C:\\Users\\<you>\\Documents\\memory.jsonl) so npx cache clears do not wipe stored entities and relations.".into(),
            ),
            setup_url: Some("https://github.com/modelcontextprotocol/servers/tree/main/src/memory".into()),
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
            bundled_skill_names: vec!["waystone/structured-problem-solving".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/live-library-docs".into()],
            setup_instructions: Some(
                "Works without an API key. For higher rate limits and private repositories:\n1. Sign in at context7.com/dashboard and create a free API key.\n2. Paste it into CONTEXT7_API_KEY below (encrypted via Windows DPAPI).".into(),
            ),
            setup_url: Some("https://context7.com/dashboard".into()),
            secret_required: false,
        },
        PluginManifest {
            id: "playwright".into(),
            name: "Playwright".into(),
            description: "Automated Chromium/Edge driving, DOM snapshots, and E2E testing (npx).".into(),
            category: "Browser".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@playwright/mcp".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["waystone/browser-e2e-automation".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/git-history-and-diff-review".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/cloudflare-docs-lookup".into()],
            setup_instructions: None,
            setup_url: None,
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
                "waystone/github-pr-review".into(),
                "waystone/github-issue-triage".into(),
            ],
            setup_instructions: Some(
                "1. Open GitHub > Settings > Developer settings > Personal access tokens (Fine-grained or Classic).\n2. Fine-grained PAT: grant Contents, Issues, and Pull Requests (Read & write) on your target repositories. Classic PAT: select repo (plus workflow / read:org if needed).\n3. Generate the token and paste it into GITHUB_PAT below (encrypted via Windows DPAPI).".into(),
            ),
            setup_url: Some("https://github.com/settings/tokens".into()),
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
            bundled_skill_names: vec!["waystone/linear-issue-workflow".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://linear.app/docs/mcp".into()),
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
            bundled_skill_names: vec!["waystone/notion-knowledge-sync".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://developers.notion.com/docs/mcp".into()),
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
            bundled_skill_names: vec!["waystone/sentry-error-triage".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://docs.sentry.io/product/sentry-mcp/".into()),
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
            bundled_skill_names: vec!["waystone/chrome-devtools-debugging".into()],
            setup_instructions: None,
            setup_url: None,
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
            bundled_skill_names: vec!["waystone/cloudflare-platform-ops".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://developers.cloudflare.com/agents/model-context-protocol/".into()),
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
            bundled_skill_names: vec!["waystone/stripe-payments-ops".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.\nNote: Stripe OAuth sessions expire after 14 days; click Reconnect when prompted.".into(),
            ),
            setup_url: Some("https://docs.stripe.com/mcp".into()),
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
            bundled_skill_names: vec!["waystone/firebase-app-development".into()],
            setup_instructions: Some(
                "Uses your local Firebase CLI login (no API key required):\n1. Run `npx -y firebase-tools@latest login` once in PowerShell and complete Google sign-in.\n2. Enable this server and click Refresh Tools.".into(),
            ),
            setup_url: Some("https://firebase.google.com/docs/cli".into()),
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
            bundled_skill_names: vec!["waystone/figma-design-to-code".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://developers.figma.com/docs/figma-mcp-server/".into()),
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
            bundled_skill_names: vec!["waystone/supabase-postgres-workflow".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://supabase.com/docs/guides/getting-started/mcp".into()),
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
            bundled_skill_names: vec!["waystone/netlify-deploy-ops".into()],
            setup_instructions: Some(
                "Click 'Sign in with Chrome' to authorize via OAuth 2.1 (PKCE + DPAPI encrypted). Optionally paste a personal access token below as a fallback.".into(),
            ),
            setup_url: Some("https://docs.netlify.com/build/build-with-ai/netlify-mcp-server/".into()),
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
            bundled_skill_names: vec!["waystone/gemini-api-development".into()],
            setup_instructions: None,
            setup_url: None,
            secret_required: false,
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
            bundled_skill_names: vec!["waystone/mongodb-atlas-queries".into()],
            setup_instructions: Some(
                "1. Open MongoDB Atlas > Database > Connect > Drivers (or use your local MongoDB URI).\n2. Copy the URI: mongodb+srv://<user>:<password>@<cluster>.mongodb.net/<db>?retryWrites=true&w=majority (or mongodb://127.0.0.1:27017/<db>).\n3. Paste it into MDB_MCP_CONNECTION_STRING below (encrypted via Windows DPAPI; passed via environment variable, never CLI args).".into(),
            ),
            setup_url: Some("https://cloud.mongodb.com".into()),
            secret_required: true,
        },
    ]
}

/// Syncs bundled plugin `SKILL.md` files into `%APPDATA%\Waystone\plugins\...` and SQLite.
/// Skills belonging to disabled plugins remain indexed with `available = false`.
pub fn sync_bundled_plugin_skills(db: &Database, config: &AppConfig, manifests: &[PluginManifest]) -> Result<()> {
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
            "waystone",
            "plugin:bundled",
            Some(skill_file.to_string_lossy().into_owned()),
            Some(item.plugin_id.to_string()),
            plugin_enabled,
            Some(effective_md.clone()),
        )?;
        if entry.source_url.is_none() {
            entry.source_url = Some(format!("{WAYSTONE_RAW_BASE}/{}", item.repo_rel_path));
        }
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
    fn catalog_plugins_have_icons_clean_names_and_token_instructions() {
        let icons_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/plugin-icons");
        let plugins = default_plugins();
        assert_eq!(plugins.len(), 23);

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

            // Every plugin must have an official SVG or PNG icon asset
            let svg = icons_dir.join(format!("{}.svg", m.id));
            let png = icons_dir.join(format!("{}.png", m.id));
            assert!(
                svg.exists() || png.exists(),
                "Plugin `{}` is missing an official icon in {}",
                m.id,
                icons_dir.display()
            );

            // Any plugin requiring/accepting tokens, secrets, or OAuth must provide clear docs
            let needs_auth_docs = match &m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::BearerSecret { .. } | AuthMode::OAuth2 { .. },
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
