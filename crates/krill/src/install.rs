//! `krill install <agent>`: register Krill's MCP server (or skill) with an agent.
//!
//! Agents with an `mcp add` command get that command run (it knows its own config format);
//! Gemini CLI and Cursor get their JSON file merged (with a backup); every other agent and the
//! agent frameworks get the exact snippet printed. docs/INTEGRATIONS.md has the full list.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The skill for agents that read `~/.agents/skills` (Pi, Codex, Gemini CLI, Cursor, Goose...).
pub const SKILL: &str = include_str!("../../../integrations/skills/krill/SKILL.md");

enum How {
    /// Run the agent's own command; `{krill}` is replaced by Krill's absolute path.
    Cli(&'static [&'static str]),
    /// Merge `{ <key>: { "krill": entry } }` into a JSON file under the home directory.
    JsonFile { path: &'static str, key: &'static str, stdio_type: bool },
    /// Print instructions (config snippet or code).
    Print(&'static str),
}

struct Agent {
    id: &'static str,
    name: &'static str,
    /// Program whose presence on PATH means the agent is installed.
    detect: Option<&'static str>,
    how: How,
}

const AGENTS: &[Agent] = &[
    Agent { id: "claude-code", name: "Claude Code", detect: Some("claude"), how: How::Cli(&["claude", "mcp", "add", "--scope", "user", "krill", "--", "{krill}", "mcp"]) },
    Agent { id: "codex", name: "OpenAI Codex CLI", detect: Some("codex"), how: How::Cli(&["codex", "mcp", "add", "krill", "--", "{krill}", "mcp"]) },
    Agent { id: "pi", name: "Pi", detect: Some("pi"), how: How::Cli(&["pi", "mcp", "add", "krill", "--", "{krill}", "mcp"]) },
    Agent { id: "opencode", name: "OpenCode", detect: Some("opencode"), how: How::Cli(&["opencode", "mcp", "add", "krill", "--", "{krill}", "mcp"]) },
    Agent { id: "cline", name: "Cline (CLI)", detect: Some("cline"), how: How::Cli(&["cline", "mcp", "add", "krill", "--yes", "--", "{krill}", "mcp"]) },
    Agent { id: "crush", name: "Crush", detect: Some("crush"), how: How::Cli(&["crush", "mcp", "add", "krill", "--command", "{krill}", "--args", "mcp"]) },
    Agent { id: "amp", name: "Amp", detect: Some("amp"), how: How::Cli(&["amp", "mcp", "add", "krill", "--", "{krill}", "mcp"]) },
    Agent { id: "qwen", name: "Qwen Code", detect: Some("qwen"), how: How::Cli(&["qwen", "mcp", "add", "--scope", "user", "krill", "{krill}", "mcp"]) },
    Agent { id: "gemini", name: "Gemini CLI", detect: Some("gemini"), how: How::JsonFile { path: ".gemini/settings.json", key: "mcpServers", stdio_type: false } },
    Agent { id: "cursor", name: "Cursor", detect: Some("cursor"), how: How::JsonFile { path: ".cursor/mcp.json", key: "mcpServers", stdio_type: true } },
    Agent { id: "windsurf", name: "Windsurf / Devin Local", detect: None, how: How::Print("Add to ~/.config/devin/mcp_config.json (older versions: mcpServers in the main config):\n{\"mcpServers\": {\"krill\": {\"command\": \"{krill}\", \"args\": [\"mcp\"]}}}") },
    Agent { id: "vscode", name: "VS Code Copilot / Copilot CLI", detect: Some("code"), how: How::JsonFile { path: ".copilot/mcp-config.json", key: "mcpServers", stdio_type: true } },
    Agent { id: "zed", name: "Zed", detect: Some("zed"), how: How::Print("Add to Zed settings.json:\n\"context_servers\": {\"krill\": {\"command\": \"{krill}\", \"args\": [\"mcp\"]}}") },
    Agent { id: "continue", name: "Continue", detect: None, how: How::Print("Add to ~/.continue/config.yaml:\nmcpServers:\n  - name: krill\n    command: {krill}\n    args: [mcp]") },
    Agent { id: "goose", name: "Goose", detect: Some("goose"), how: How::Print("Add to ~/.config/goose/config.yaml:\nextensions:\n  krill:\n    name: Krill\n    cmd: {krill}\n    args: [mcp]\n    enabled: true\n    type: stdio\n    timeout: 300") },
    Agent { id: "roo", name: "Roo Code", detect: None, how: How::Print("Add to .roo/mcp.json (or the global mcp_settings.json):\n{\"mcpServers\": {\"krill\": {\"command\": \"{krill}\", \"args\": [\"mcp\"]}}}") },
    Agent { id: "kilo", name: "Kilo Code", detect: None, how: How::Print("Add to ~/.config/kilo/kilo.jsonc:\n{\"mcp\": {\"krill\": {\"type\": \"local\", \"command\": [\"{krill}\", \"mcp\"], \"enabled\": true}}}") },
    Agent { id: "warp", name: "Warp", detect: None, how: How::JsonFile { path: ".warp/.mcp.json", key: "mcpServers", stdio_type: false } },
    Agent { id: "junie", name: "JetBrains Junie", detect: Some("junie"), how: How::JsonFile { path: ".junie/mcp/mcp.json", key: "mcpServers", stdio_type: false } },
    Agent { id: "aider", name: "Aider (no MCP)", detect: Some("aider"), how: How::Print("Aider has no MCP. Run Krill as a command inside a chat:\n/run {krill} search \"your query\"\n/run {krill} fetch https://example.com") },
    Agent { id: "pydantic-ai", name: "PydanticAI", detect: None, how: How::Print("from fastmcp.client.transports import StdioTransport\nfrom pydantic_ai import Agent\nfrom pydantic_ai.mcp import MCPToolset\n\nkrill = MCPToolset(StdioTransport(command=\"{krill}\", args=[\"mcp\"]))\nagent = Agent(\"<model>\", toolsets=[krill])") },
    Agent { id: "langchain", name: "LangChain / LangGraph (Python)", detect: None, how: How::Print("# pip install \"langchain[mcp]\"\nfrom langchain.mcp import MCPAdapter\n\nconfig = {\"mcpServers\": {\"krill\": {\"command\": \"{krill}\", \"args\": [\"mcp\"]}}}\nasync with MCPAdapter(config) as adapter:\n    tools = await adapter.list_tools()   # give these to your agent\n# Older installs: langchain_mcp_adapters.client.MultiServerMCPClient(\n#   {\"krill\": {\"transport\": \"stdio\", \"command\": \"{krill}\", \"args\": [\"mcp\"]}})") },
    Agent { id: "openai-agents", name: "OpenAI Agents SDK (Python)", detect: None, how: How::Print("from agents import Agent\nfrom agents.mcp import MCPServerStdio\n\nasync with MCPServerStdio(name=\"krill\", params={\"command\": \"{krill}\", \"args\": [\"mcp\"]}) as krill:\n    agent = Agent(name=\"Assistant\", mcp_servers=[krill])") },
    Agent { id: "vercel-ai", name: "Vercel AI SDK", detect: None, how: How::Print("import { createMCPClient } from '@ai-sdk/mcp';\nimport { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';\n\nconst krill = await createMCPClient({\n  transport: new StdioClientTransport({ command: '{krill}', args: ['mcp'] }),\n});\nconst tools = await krill.tools();") },
    Agent { id: "http", name: "Any HTTP-only MCP client (n8n, Dify, Open WebUI...)", detect: None, how: How::Print("Start Krill as a Streamable HTTP MCP server and point the client at it:\n{krill} mcp --http 127.0.0.1:8080\nURL: http://127.0.0.1:8080/mcp") },
];

fn krill_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "krill".into())
}

fn on_path(program: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&paths).any(|dir| {
        let p = dir.join(program);
        p.is_file() || p.with_extension("exe").is_file()
    })
}

fn home() -> Result<PathBuf> {
    directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .context("no home directory")
}

pub fn list() {
    println!("krill install <agent>   (or: krill install skill | krill install --detected)\n");
    for a in AGENTS {
        let found = a.detect.is_some_and(on_path);
        let how = match a.how {
            How::Cli(_) => "runs its `mcp add`",
            How::JsonFile { .. } => "edits its config file",
            How::Print(_) => "prints the snippet",
        };
        println!("  {:<14} {:<36} {}{}", a.id, a.name, how, if found { "  [installed]" } else { "" });
    }
    println!("  {:<14} {:<36} {}", "skill", "Agent Skill in ~/.agents/skills", "writes SKILL.md");
    println!("\nFull guide: docs/INTEGRATIONS.md");
}

/// Writes the skill to `~/.agents/skills/krill/SKILL.md` (or `<dir>/krill/SKILL.md`).
pub fn install_skill(dir: Option<&Path>) -> Result<()> {
    let base = match dir {
        Some(d) => d.to_path_buf(),
        None => home()?.join(".agents/skills"),
    };
    let target = base.join("krill");
    std::fs::create_dir_all(&target)?;
    let file = target.join("SKILL.md");
    std::fs::write(&file, SKILL)?;
    println!("wrote {}", file.display());
    Ok(())
}

fn merge_json(path: &Path, key: &str, stdio_type: bool, krill: &str) -> Result<()> {
    let mut root: serde_json::Value = if path.exists() {
        let raw = std::fs::read_to_string(path)?;
        if raw.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&raw).with_context(|| {
                format!("{} is not plain JSON (comments?); add the entry by hand", path.display())
            })?
        }
    } else {
        serde_json::json!({})
    };
    let mut entry = serde_json::json!({"command": krill, "args": ["mcp"]});
    if stdio_type {
        entry["type"] = serde_json::json!("stdio");
    }
    let obj = root.as_object_mut().context("config root is not a JSON object")?;
    let servers = obj.entry(key).or_insert_with(|| serde_json::json!({}));
    servers
        .as_object_mut()
        .with_context(|| format!("`{key}` is not a JSON object"))?
        .insert("krill".into(), entry);
    if path.exists() {
        let backup = path.with_extension("json.krill-backup");
        std::fs::copy(path, &backup)?;
        println!("backup {}", backup.display());
    } else if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&root)? + "\n")?;
    println!("added krill to {}", path.display());
    Ok(())
}

pub fn install(id: &str, print_only: bool) -> Result<()> {
    let Some(agent) = AGENTS.iter().find(|a| a.id == id) else {
        bail!("unknown agent `{id}`; `krill install` lists them");
    };
    let krill = krill_path();
    match &agent.how {
        How::Cli(argv) => {
            let argv: Vec<String> = argv.iter().map(|a| a.replace("{krill}", &krill)).collect();
            println!("{}: {}", agent.name, argv.join(" "));
            if print_only {
                return Ok(());
            }
            if !on_path(&argv[0]) {
                bail!("`{}` is not on PATH; install {} first or run the command above later", argv[0], agent.name);
            }
            let status = Command::new(&argv[0]).args(&argv[1..]).status()?;
            if !status.success() {
                bail!("`{}` failed ({status})", argv.join(" "));
            }
        }
        How::JsonFile { path, key, stdio_type } => {
            let file = home()?.join(path);
            println!("{}: add krill under `{key}` in {}", agent.name, file.display());
            if !print_only {
                merge_json(&file, key, *stdio_type, &krill)?;
            }
        }
        How::Print(text) => {
            println!("{}:\n\n{}\n", agent.name, text.replace("{krill}", &krill));
        }
    }
    Ok(())
}

/// Installs into every agent found on PATH that `krill install` can configure by itself.
pub fn install_detected(print_only: bool) -> Result<()> {
    let mut done = 0;
    for a in AGENTS.iter().filter(|a| !matches!(a.how, How::Print(_))) {
        if a.detect.is_some_and(on_path) {
            if let Err(e) = install(a.id, print_only) {
                eprintln!("{}: {e:#}", a.name);
            } else {
                done += 1;
            }
        }
    }
    if done == 0 {
        println!("No supported agent found on PATH. `krill install` lists them all.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_other_servers_and_backs_up() {
        let dir = std::env::temp_dir().join(format!("krill-install-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mcp.json");
        std::fs::write(&file, r#"{"mcpServers": {"other": {"command": "x"}}, "theme": "dark"}"#).unwrap();
        merge_json(&file, "mcpServers", true, "/bin/krill").unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["krill"]["args"][0], "mcp");
        assert_eq!(v["mcpServers"]["krill"]["type"], "stdio");
        assert_eq!(v["theme"], "dark");
        assert!(dir.join("mcp.json.krill-backup").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn jsonc_files_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("krill-install-jsonc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, "{ // comment\n }").unwrap();
        assert!(merge_json(&file, "mcpServers", false, "/bin/krill").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ // comment\n }");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<&str> = AGENTS.iter().map(|a| a.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }
}
