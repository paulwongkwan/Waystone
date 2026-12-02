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
        plugin_id: "canva",
        rel_dir: "canva-design-workflow",
        repo_rel_path: "canva/SKILL.md",
        markdown: include_str!("../../../assets/default-plugins/canva/SKILL.md"),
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

/// Returns the 14 curated Docker-MCP-Toolkit-style plugins for native Windows.
pub fn default_plugins() -> Vec<PluginManifest> {
    vec![
        PluginManifest {
            id: "filesystem".into(),
            name: "Filesystem (Built-in Rust)".into(),
            description: "Safe sandboxed read, list, search, and metadata tools for local Windows directories.".into(),
            category: "Core".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec!["waystone/safe-workspace-exploration".into()],
        },
        PluginManifest {
            id: "fetch".into(),
            name: "Web Fetch (Built-in Rust)".into(),
            description: "Fetch HTTP/HTTPS pages and convert HTML cleanly into stripped Markdown/text.".into(),
            category: "Web".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec!["waystone/web-doc-research".into()],
        },
        PluginManifest {
            id: "time".into(),
            name: "Time & Timezones (Built-in Rust)".into(),
            description: "Current UTC/local clock and IANA timezone conversions.".into(),
            category: "Utilities".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec!["waystone/timezone-scheduling".into()],
        },
        PluginManifest {
            id: "windows-diagnostics".into(),
            name: "Windows Diagnostics (Built-in Rust)".into(),
            description: "Read-only Windows OS/RAM stats, process list, clipboard text, and port check.".into(),
            category: "Windows".into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["waystone/windows-env-triage".into()],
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
        },
        PluginManifest {
            id: "context7".into(),
            name: "Context7 Library Docs".into(),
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
        },
        PluginManifest {
            id: "playwright".into(),
            name: "Playwright Browser Automation".into(),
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
        },
        PluginManifest {
            id: "git".into(),
            name: "Git Repository Tools".into(),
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
        },
        PluginManifest {
            id: "cloudflare-docs".into(),
            name: "Cloudflare Docs (Remote)".into(),
            description: "Official Cloudflare developer documentation remote Streamable HTTP MCP.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://docs.mcp.cloudflare.com/mcp".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["waystone/cloudflare-docs-lookup".into()],
        },
        PluginManifest {
            id: "github".into(),
            name: "GitHub (Remote OAuth / PAT)".into(),
            description: "Official GitHub Copilot MCP for PRs, issues, repositories, and Actions.".into(),
            category: "VCS".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://api.githubcopilot.com/mcp/".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec!["repo".into(), "read:user".into()],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![
                "waystone/github-pr-review".into(),
                "waystone/github-issue-triage".into(),
            ],
        },
        PluginManifest {
            id: "linear".into(),
            name: "Linear (Remote OAuth)".into(),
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
        },
        PluginManifest {
            id: "notion".into(),
            name: "Notion (Remote OAuth)".into(),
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
        },
        PluginManifest {
            id: "sentry".into(),
            name: "Sentry (Remote OAuth)".into(),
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
        },
        // Antigravity Official & Partner MCP Plugins
        PluginManifest {
            id: "chrome-devtools".into(),
            name: "Chrome DevTools (Antigravity)".into(),
            description: "Inspect live Chrome tabs, console logs, network requests, CSS, and Lighthouse audits.".into(),
            category: "Browser".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "chrome-devtools-mcp@latest".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["antigravity/chrome-devtools-debugging".into()],
        },
        PluginManifest {
            id: "cloudflare".into(),
            name: "Cloudflare Platform (Antigravity)".into(),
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
            bundled_skill_names: vec!["antigravity/cloudflare-platform-ops".into()],
        },
        PluginManifest {
            id: "stripe".into(),
            name: "Stripe Payments (Antigravity)".into(),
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
            bundled_skill_names: vec!["antigravity/stripe-payments-ops".into()],
        },
        PluginManifest {
            id: "firebase".into(),
            name: "Firebase (Antigravity)".into(),
            description: "Official Firebase MCP for Firestore, Auth, Security Rules, and Hosting (npx).".into(),
            category: "Cloud".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "firebase-tools@latest".into(), "mcp".into()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["antigravity/firebase-app-development".into()],
        },
        PluginManifest {
            id: "figma".into(),
            name: "Figma (Antigravity)".into(),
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
            bundled_skill_names: vec!["antigravity/figma-design-to-code".into()],
        },
        PluginManifest {
            id: "canva".into(),
            name: "Canva (Antigravity)".into(),
            description: "Create, edit, resize, and brand-check Canva designs via Canva's remote OAuth MCP.".into(),
            category: "Design".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://mcp.canva.com/mcp".into(),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["antigravity/canva-design-workflow".into()],
        },
        PluginManifest {
            id: "supabase".into(),
            name: "Supabase (Antigravity)".into(),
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
            bundled_skill_names: vec!["antigravity/supabase-postgres-workflow".into()],
        },
        PluginManifest {
            id: "netlify".into(),
            name: "Netlify (Antigravity)".into(),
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
            bundled_skill_names: vec!["antigravity/netlify-deploy-ops".into()],
        },
        PluginManifest {
            id: "gemini-api-docs".into(),
            name: "Gemini API Docs (Antigravity)".into(),
            description: "Official Gemini API documentation remote MCP server for models and SDKs.".into(),
            category: "Docs".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://gemini-api-docs-mcp.dev".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["antigravity/gemini-api-development".into()],
        },
        PluginManifest {
            id: "mongodb-atlas".into(),
            name: "MongoDB Atlas (Antigravity)".into(),
            description: "Inspect MongoDB collections, schemas, and run queries via MongoDB MCP (npx).".into(),
            category: "Database".into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "mongodb-mcp-server@latest".into()],
                env_keys: vec!["MDB_MCP_CONNECTION_STRING".into()],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec!["antigravity/mongodb-atlas-queries".into()],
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
