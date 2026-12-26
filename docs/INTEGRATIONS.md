# Integrations

How to plug Pírgano into your agent. 55 verified setups, checked against vendor docs on 2026-12-11.

If `pirgano` is not on your `PATH`, use its absolute path in every snippet below.

## 1. Quick start

```bash
pirgano setup     # stores the free OURRS key (+ optional Bluesky credentials)
pirgano config    # shows which sources are on/off and how to enable each
```

The OURRS key is the main web source. Without it, general web results are thin.

Then pick one:

- **Quickest:** `pirgano install --detected` registers Pírgano in every supported agent it finds on
  your `PATH`, except those with their own web search (Claude Code, Codex, Gemini CLI, Cursor,
  Amp: add `--include-own-search`, or name one); `pirgano uninstall <agent>` undoes it; `pirgano install <agent>` does one (`pirgano install` lists them). For agents with an
  `mcp add` command (Claude Code, Codex, Pi, OpenCode, Cline, Crush, Amp, Qwen Code) it runs that
  command; for Gemini CLI, Cursor, VS Code Copilot, Warp and Junie it adds Pírgano to their JSON
  config (keeping a `.pirgano-backup`); for the rest, and for frameworks, it prints the snippet.
  Add `--print` to see what it would do without changing anything.
- **Skill:** `pirgano install skill` writes `~/.agents/skills/pirgano/SKILL.md` (agents below).
- **Manual:** copy the snippet for your agent from this page.

Check it worked by asking the agent to search something; `pirgano config` shows which sources are on.

### Ways to run Pírgano

| Mode | Command | Tools |
|---|---|---|
| MCP stdio (default) | `pirgano mcp` | `web_search`, `web_fetch`, `web_documents`, `pirgano_config` |
| MCP stdio, full | `pirgano mcp --full` | `web_search` (queries), `web_fetch` (urls), `web_documents`, `web_research`, `web_investigate`, `web_map`, `web_images`, `web_capabilities`, `web_scrape` (default build) |
| MCP Streamable HTTP | `pirgano mcp --http 127.0.0.1:8080` | full tools, endpoint `http://127.0.0.1:8080/mcp` |
| CLI | `pirgano search "q"`, `pirgano fetch URL` | any agent that can run a command |

For discovery and monitoring use [isolated profiles](PROFILES.md). Check [the agent guide](../integrations/skills/pirgano/SKILL.md) for mode-specific arguments and error handling.

Use `--http` for clients that cannot launch a local process (n8n, Dify, Open WebUI, ...). Use the CLI where there is no MCP at all (Aider).

### The shared skill path

Installing the skill once at `~/.agents/skills/pirgano/SKILL.md` covers the agents that read that shared directory: Codex CLI, Gemini CLI, Pi, Cursor, Roo Code, Kilo Code, Goose, Crush, Amp, OpenHands, Qwen Code, Kiro CLI (≥3.7.1), Warp, JetBrains Junie, Devin/Windsurf. Cline and VS Code Copilot are likely but only partly documented (see their sections).

## 2. Summary table

| Agent | How | Where the config lives |
|---|---|---|
| Claude Code | MCP stdio + skill | `.mcp.json`, `~/.claude.json`; `claude mcp add` |
| OpenAI Codex CLI | MCP stdio + skill | `~/.codex/config.toml`; `codex mcp add` |
| Gemini CLI | MCP stdio + skill | `~/.gemini/settings.json`, `.gemini/settings.json` |
| OpenCode | MCP stdio + skill | `opencode.jsonc` → `mcp`; `opencode mcp add` |
| Pi | MCP stdio + skill | `~/.pi/agent/mcp.json`, `.pi/mcp.json`; `pi mcp add` |
| Cursor | MCP stdio + skill | `.cursor/mcp.json`, `~/.cursor/mcp.json` |
| Windsurf (Devin Local) | MCP stdio + skill | `.devin/mcp_config.json`, `~/.config/devin/mcp_config.json` |
| Cline | MCP stdio + skill (likely) | `~/.cline/data/settings/cline_mcp_settings.json`; `cline mcp add` |
| Roo Code | MCP stdio + skill | `.roo/mcp.json`, global `mcp_settings.json` |
| Kilo Code | MCP stdio + skill | `kilo.jsonc`, `~/.config/kilo/kilo.jsonc` → `mcp` |
| Continue | MCP stdio | `~/.continue/config.yaml` → `mcpServers` |
| Zed | MCP stdio | Zed `settings.json` → `context_servers` |
| VS Code + Copilot | MCP stdio + skill | `.mcp.json`, `~/.copilot/mcp-config.json` |
| Goose | MCP stdio + skill | `~/.config/goose/config.yaml` → `extensions` |
| Aider | CLI only | `CONVENTIONS.md`, `.aider.conf.yml` |
| Crush | MCP stdio + skill | `crush.json`; `crush mcp add` |
| Amp | MCP stdio + skill | `.amp/settings.json`, `~/.config/amp/settings.json` → `amp.mcpServers` |
| OpenHands | MCP stdio + skill | `~/.openhands/settings.json`, or SDK `mcp_config` |
| Qwen Code | MCP stdio + skill | `~/.qwen/settings.json`, `.qwen/settings.json` |
| Kiro | MCP stdio + skill | MCP config JSON via command palette |
| Warp | MCP stdio + skill | `~/.warp/.mcp.json`, `.warp/.mcp.json` |
| JetBrains AI Assistant | MCP stdio | Settings → Tools → AI Assistant → MCP |
| JetBrains Junie | MCP stdio + skill | `.junie/mcp/mcp.json`, `~/.junie/mcp/mcp.json` |
| PydanticAI | MCP stdio in code | code |
| LangChain / LangGraph | MCP stdio in code | code (`langchain[mcp]`) |
| LlamaIndex | MCP stdio in code | code |
| CrewAI | MCP stdio in code | code |
| Microsoft Agent Framework | MCP stdio in code | code |
| AutoGen | MCP stdio in code | code |
| AG2 | MCP stdio in code | code |
| OpenAI Agents SDK (Python) | MCP stdio in code | code |
| Google ADK | MCP stdio in code | code |
| smolagents | MCP stdio in code | code |
| Agno | MCP stdio in code | code |
| Haystack | MCP stdio in code | code |
| DSPy | MCP stdio in code (manual) | code |
| Semantic Kernel | MCP stdio in code | code |
| Strands Agents | MCP stdio in code | code |
| Letta | MCP stdio (partial) + skill | `client.mcp_servers.create(...)` |
| CAMEL | MCP stdio via JSON file | `mcp_servers_config.json` |
| Claude Agent SDK | MCP stdio in code + skill | code or `.mcp.json` |
| Vercel AI SDK | MCP stdio in code | code |
| Mastra | MCP stdio in code | code |
| LangChain.js | MCP stdio in code | code |
| OpenAI Agents SDK (JS) | MCP stdio in code | code |
| VoltAgent | MCP stdio in code | code |
| Rig | MCP via `rig-rmcp` (unverified) | code |
| Spring AI | MCP stdio | `application.yml` → `spring.ai.mcp.client.stdio.connections` |
| n8n | MCP HTTP | MCP Client Tool node |
| Dify | MCP HTTP | Tools → MCP Server (URL) |
| Flowise | MCP stdio or HTTP (UI) | Agent node → Custom MCP (stored in DB) |
| Open WebUI | MCP HTTP | Admin → Tools → Connections → MCP |
| LibreChat | MCP stdio | `librechat.yaml` → `mcpServers` |
| LM Studio | MCP stdio | in-app `mcp.json` editor |
| Jan | MCP stdio | Settings → MCP Servers |

## 3. Coding agents and IDEs

### Claude Code

```bash
claude mcp add pirgano -- pirgano mcp
```

or `.mcp.json` in the repo root:

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

Skill: `~/.claude/skills/pirgano/SKILL.md` (or project `.claude/skills/`).
Source: <https://code.claude.com/docs/en/mcp.md>

### OpenAI Codex CLI

```toml
# ~/.codex/config.toml
[mcp_servers.pirgano]
command = "pirgano"
args = ["mcp"]
```

or `codex mcp add pirgano -- pirgano mcp`. `/mcp` in the TUI lists servers.
Skill: `~/.agents/skills/` is read directly.
Source: <https://developers.openai.com/codex/mcp.md>

### Gemini CLI

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

in `~/.gemini/settings.json` or `.gemini/settings.json`. Keys: `command`, `args`, `env`, `cwd`, `timeout`, `trust`, `includeTools`/`excludeTools`.
Skill: `~/.agents/skills/` or `~/.gemini/skills/`.
Source: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/tools/mcp-server.md>

### OpenCode

```bash
opencode mcp add pirgano -- pirgano mcp
```

which writes `~/.config/opencode/opencode.jsonc` (checked with OpenCode 1.19.6):

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "pirgano": {
      "type": "local",
      "command": ["pirgano", "mcp"]
    }
  }
}
```

`command` is one array holding the executable **and** its args.
Caveat: the docs also describe a V2 layout with servers under `mcp.servers`; the 1.19.6 CLI still
writes them directly under `mcp`. Prefer the CLI, which always writes the format your version reads.
Skill: `.opencode/skills/pirgano/SKILL.md`.
Source: <https://opencode.ai/docs/mcp-servers.md>

### Pi

```bash
pi mcp add pirgano -- pirgano mcp
```

or `~/.pi/agent/mcp.json` (same `mcpServers` shape as Claude Code). Tools appear as `mcp__pirgano__<tool>`. Stdio and Streamable HTTP only, no legacy SSE.
Skill: `~/.agents/skills/` or `~/.pi/agent/skills/`.
Source: <https://raw.githubusercontent.com/badlogic/pi-mono/main/packages/coding-agent/docs/mcp.md>

### Cursor

```json
{
  "mcpServers": {
    "pirgano": {
      "type": "stdio",
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

`.cursor/mcp.json` (project) or `~/.cursor/mcp.json` (global).
Skill: `~/.agents/skills/` or `~/.cursor/skills/`.
Source: <https://cursor.com/docs/context/mcp>
Caveat: medium confidence — Cursor's docs now redirect to "Grok Build" (`docs.grok.com/build/agents-window/mcp`). The config paths are still `.cursor/…`.

### Windsurf

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

`.devin/mcp_config.json` (project) or `~/.config/devin/mcp_config.json` (user).
Skill: `.devin/skills/`, `~/.config/devin/skills/`, also `.agents/skills/`.
Source: <https://docs.devin.ai/desktop/devin-local/customizations.md>
Caveat: medium confidence — Windsurf docs now redirect to "Devin Local", and the config location moved in a recent version (older builds kept `mcpServers` in the main config).

### Cline

```bash
cline mcp add pirgano --yes -- pirgano mcp
```

or `~/.cline/data/settings/cline_mcp_settings.json` with the usual `{"mcpServers": {"pirgano": {"command": "pirgano", "args": ["mcp"]}}}`. Override the file with `CLINE_MCP_SETTINGS_PATH`.
Skill: `.agents/skills/` (Cline's own repo ships a skill there).
Source: <https://docs.cline.bot/mcp/configuring-mcp-servers>
Caveat: skills support is medium confidence — repo evidence only, no dedicated skills page read.

### Roo Code

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

`.roo/mcp.json` (project, "Edit Project MCP") or global `mcp_settings.json` ("Edit Global MCP"). Options include `cwd`, `env`, `alwaysAllow`.
Skill: `.roo/skills/pirgano/SKILL.md`, `~/.roo/skills/pirgano/SKILL.md`, or `~/.agents/skills/`.
Source: <https://docs.roocode.com/features/mcp/using-mcp-in-roo>

### Kilo Code

```json
{
  "mcp": {
    "pirgano": {
      "type": "local",
      "command": ["pirgano", "mcp"],
      "enabled": true
    }
  }
}
```

Global `~/.config/kilo/kilo.jsonc`, project `kilo.jsonc` or `.kilo/kilo.jsonc`. `command` is an array.
Skill: `~/.agents/skills/` or `~/.kilo/skills/`.
Source: <https://kilo.ai/docs/automate/mcp/using-in-kilo-code>

### Continue

```yaml
# ~/.continue/config.yaml
mcpServers:
  - name: pirgano
    command: pirgano
    args:
      - mcp
```

Source: <https://docs.continue.dev/customize/mcp-tools>
Caveat: medium confidence — shape taken from the YAML migration reference; `SKILL.md` support is not documented. Do not assume it.

### Zed

```json
{
  "context_servers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"],
      "env": {}
    }
  }
}
```

in Zed's `settings.json`, or Settings → AI → MCP Servers.
Source: <https://zed.dev/docs/ai/mcp>
Caveat: Skill support not documented; treat as no.

### VS Code + GitHub Copilot

```json
{
  "mcpServers": {
    "pirgano": {
      "type": "stdio",
      "command": "pirgano",
      "args": ["mcp"],
      "tools": ["*"]
    }
  }
}
```

Workspace `.mcp.json`, or `$COPILOT_HOME/mcp-config.json` (`~/.copilot/mcp-config.json` when unset — Copilot CLI reads this too). `MCP: Add Server` from the command palette also works.
Skill: Agent Skills supported via the Agent Customizations editor.
Source: <https://code.visualstudio.com/docs/copilot/customization/mcp-servers>
Caveat: the docs say new Copilot setups should use the native destinations, not `.vscode/mcp.json` (old harness, removed February 2027). Skill directories depend on the selected harness — medium confidence.

### Goose

```yaml
# ~/.config/goose/config.yaml
extensions:
  pirgano:
    name: Pírgano
    cmd: pirgano
    args: [mcp]
    enabled: true
    type: stdio
    timeout: 300
```

The `/extension` CLI command and the GUI both take the same command and args.
Skill: `~/.agents/skills/` (recommended) or `.agents/skills/`; also reads `.goose/skills/` and `.claude/skills/`.
Source: <https://goose-docs.ai/docs/getting-started/using-extensions>
Caveat: the deeplink builder restricts `cmd` to a few runners (`npx`, `uvx`, `docker`, …); that limit does not apply to this YAML or to the CLI.

### Crush

```bash
crush mcp add pirgano --command pirgano --args mcp
```

or `crush.json` (`~/.local/share/crush/crush.json`):

```json
{
  "mcp": {
    "pirgano": {
      "type": "stdio",
      "command": "pirgano",
      "args": ["mcp"],
      "timeout": 10
    }
  }
}
```

Skill: `~/.agents/skills/`, `~/.config/agents/skills/`, `~/.config/crush/skills/`.
Source: <https://crush.charm.land/integrations/mcps>

### Amp

```bash
amp mcp add pirgano -- pirgano mcp
```

or `~/.config/amp/settings.json` (workspace `.amp/settings.json`):

```json
{
  "amp.mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

Skill: `~/.agents/skills/`, `~/.config/amp/skills/`, `~/.config/agents/skills/`; also reads `.claude/skills/` unless disabled.
Source: <https://ampcode.com/docs/customize/mcp>

### OpenHands

Add a stdio server in the Agent Canvas GUI, or pass it to the SDK:

```python
mcp_config = {
    "mcpServers": {
        "pirgano": {"command": "pirgano", "args": ["mcp"]}
    }
}
agent = Agent(llm=llm, tools=tools, mcp_config=mcp_config)
```

Local backend stores servers in `~/.openhands/settings.json`; there is no per-project MCP file.
Skill: install into `.agents/skills/` with `/add-skill`.
Source: <https://docs.all-hands.dev/usage/mcp>

### Qwen Code

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

`~/.qwen/settings.json` or `.qwen/settings.json`, or `qwen mcp add pirgano pirgano mcp`.
Skill: `~/.qwen/skills/pirgano/`, `.qwen/skills/pirgano/`, or `~/.agents/skills/`.
Source: <https://qwenlm.github.io/qwen-code-docs/en/users/features/mcp/>

### Kiro

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"],
      "disabled": false
    }
  }
}
```

Open it with the command palette: `Kiro: Open workspace MCP config (JSON)` / `Kiro: Open user MCP config (JSON)`.
Skill: `.kiro/skills/`, `~/.kiro/skills/`; Kiro CLI ≥3.7.1 also reads `.agents/skills/` and `~/.agents/skills/`.
Source: <https://kiro.dev/docs/mcp/>
Caveat: medium confidence — the docs page gives the palette command but not the literal file path.

### Warp

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

`~/.warp/.mcp.json` (global) or `{repo_root}/.warp/.mcp.json` (project). Set `working_directory` if your command uses relative paths.
Skill: `.warp/skills/pirgano/SKILL.md`, or `~/.agents/skills/` (recommended).
Source: <https://docs.warp.dev/agent-platform/capabilities/mcp>

### JetBrains AI Assistant

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

Settings → Tools → AI Assistant → Model Context Protocol → Add.
Source: <https://www.jetbrains.com/help/ai-assistant/mcp.html>
Caveat: medium confidence — newer JetBrains agents share `~/.jetbrains/mcp/mcp.json`, inferred from the Junie page. Skill support for the AI Assistant is unclear.

### JetBrains Junie (CLI / ACP / IDE)

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

`.junie/mcp/mcp.json` (project), `~/.junie/mcp/mcp.json` (user). Use `url` instead of `command` for HTTP, and omit `type`. Optional `timeout` in ms (default 60000).
Skill: `.junie/skills/`, `~/.junie/skills/`, or `~/.agents/skills/`.
Source: <https://junie.jetbrains.com/docs/junie-cli-mcp-configuration.html>

## 4. Python frameworks

### PydanticAI

```python
from fastmcp.client.transports import StdioTransport
from pydantic_ai import Agent
from pydantic_ai.mcp import MCPToolset

toolset = MCPToolset(StdioTransport(command="pirgano", args=["mcp"]))
agent = Agent("openai:gpt-6.1-sol", toolsets=[toolset])
```

Source: <https://ai.pydantic.dev/mcp/client/>

### LangChain / LangGraph

```python
from langchain.mcp import MCPAdapter

config = {"mcpServers": {"pirgano": {"command": "pirgano", "args": ["mcp"]}}}
async with MCPAdapter(config) as adapter:
    tools = await adapter.list_tools()
```

Install `langchain[mcp]`. The old `langchain-mcp-adapters` package (`MultiServerMCPClient`, `get_tools()`) still works but is no longer maintained.
Source: <https://docs.langchain.com/oss/python/migrate/langchain-mcp-adapters>

### LlamaIndex

```python
from llama_index.tools.mcp import BasicMCPClient, McpToolSpec

mcp_client = BasicMCPClient("pirgano", args=["mcp"])
tools = await McpToolSpec(client=mcp_client).to_tool_list_async()
```

Source: <https://developers.llamaindex.ai/python/framework/module_guides/mcp/llamaindex_mcp/index.md>

### CrewAI

```python
from crewai import Agent
from crewai.mcp import MCPServerStdio

agent = Agent(
    role="Research Analyst",
    goal="Research with web tools",
    backstory="Expert researcher",
    mcps=[MCPServerStdio(command="pirgano", args=["mcp"])],
)
```

Source: <https://docs.crewai.com/en/mcp/overview>

### Microsoft Agent Framework

```python
from agent_framework import Agent, MCPStdioTool

async with MCPStdioTool(name="pirgano", command="pirgano", args=["mcp"]) as mcp_server:
    agent = Agent(client=..., name="ResearchAgent", instructions="...")
    result = await agent.run("search for X", tools=mcp_server)
```

Needs `mcp>=2.2.0,<3`. .NET uses `McpClient.CreateAsync(new StdioClientTransport(...))`.
Source: <https://learn.microsoft.com/en-us/agent-framework/agents/tools/local-mcp-tools>

### AutoGen

```python
from autogen_ext.tools.mcp import McpWorkbench, StdioServerParams

server_params = StdioServerParams(command="pirgano", args=["mcp"])
async with McpWorkbench(server_params) as workbench:
    ...
```

Source: <https://microsoft.github.io/autogen/stable/reference/python/autogen_ext.tools.mcp.html>

### AG2

```python
from ag2 import Agent
from ag2.tools import MCPStdioServerConfig, MCPToolkit

agent = Agent(
    name="Research bot",
    tools=[MCPToolkit(MCPStdioServerConfig(command="pirgano", args=["mcp"]))],
)
```

Source: <https://docs.ag2.ai/docs/user-guide/tools/mcp_servers/>

### OpenAI Agents SDK (Python)

```python
from agents import Agent
from agents.mcp import MCPServerStdio

async with MCPServerStdio(
    name="Pírgano",
    params={"command": "pirgano", "args": ["mcp"]},
) as server:
    agent = Agent(name="Assistant", mcp_servers=[server])
```

Source: <https://openai.github.io/openai-agents-python/mcp/>

### Google ADK

```python
from google.adk.tools.mcp_tool import McpToolset
from google.adk.tools.mcp_tool.mcp_session_manager import StdioConnectionParams
from mcp import StdioServerParameters

toolset = McpToolset(
    connection_params=StdioConnectionParams(
        server_params=StdioServerParameters(command="pirgano", args=["mcp"]),
    ),
    tool_filter=["web_search", "web_fetch"],
)
```

Source: <https://adk.dev/tools-custom/mcp-tools/index.md>

### smolagents

```python
from smolagents import MCPClient, CodeAgent
from mcp import StdioServerParameters

with MCPClient(StdioServerParameters(command="pirgano", args=["mcp"])) as tools:
    agent = CodeAgent(tools=tools, model=model, add_base_tools=True)
    agent.run("Find the latest on X")
```

Source: <https://huggingface.co/docs/smolagents/tutorials/tools>

### Agno

```python
from agno.tools.mcp import MCPTools

agent = Agent(tools=[MCPTools(command="pirgano mcp")])
```

One command string; stdio is used when no `url` is given.
Source: <https://docs.agno.com/tools/mcp/overview>

### Haystack

```python
from haystack_integrations.tools.mcp import MCPTool, StdioServerInfo

server_info = StdioServerInfo(command="pirgano", args=["mcp"])
tool = MCPTool(name="web_search", server_info=server_info)
```

Source: <https://docs.haystack.deepset.ai/docs/mcptool>

### DSPy

```python
import dspy
from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

async with stdio_client(StdioServerParameters(command="pirgano", args=["mcp"])) as (read, write):
    async with ClientSession(read, write) as session:
        await session.initialize()
        response = await session.list_tools()
        dspy_tools = [dspy.Tool.from_mcp_tool(session, tool) for tool in response.tools]
```

DSPy has no built-in MCP client; this is the manual path.
Source: <https://raw.githubusercontent.com/stanfordnlp/dspy/main/docs/docs/learn/programming/mcp.md>

### Semantic Kernel

```python
from semantic_kernel.connectors.mcp import MCPStdioPlugin

async with MCPStdioPlugin(name="Pírgano", command="pirgano", args=["mcp"]) as pirgano_plugin:
    kernel = Kernel()
    kernel.add_plugin(pirgano_plugin)
```

Install `semantic-kernel[mcp]`.
Source: <https://learn.microsoft.com/en-us/semantic-kernel/concepts/plugins/adding-mcp-plugins>

### Strands Agents

```python
from mcp import stdio_client, StdioServerParameters
from strands import Agent
from strands.tools.mcp import MCPClient

mcp_client = MCPClient(lambda: stdio_client(
    StdioServerParameters(command="pirgano", args=["mcp"])
))
agent = Agent(tools=[mcp_client])
agent("what's new in Rust 1.9x?")
```

TS and Rust SDKs have the same idea (`McpClient` / `McpTransport::stdio`).
Source: <https://strandsagents.com/docs/user-guide/sdk/tools/mcp-tools/>

### Letta

```python
client.mcp_servers.create(
    server_name="pirgano",
    config={"mcp_server_type": "stdio", "command": "pirgano", "args": ["mcp"]},
)
```

Caveat: stdio is labelled "Docker only" for the Letta server (it runs stdio servers in a container); the Node SDK can connect stdio from the host. For the Letta app or CLI, Letta recommends skills instead of MCP.
Source: <https://docs.letta.com/guides/agents/mcp>

### CAMEL

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

```python
from camel.toolkits.mcp_toolkit import MCPToolkit

mcp_toolkit = MCPToolkit(config_path="mcp_servers_config.json")
await mcp_toolkit.connect()
```

Source: <https://docs.camel-ai.org/key_modules/tools>

### Claude Agent SDK

```python
options = ClaudeAgentOptions(
    mcp_servers={"pirgano": {"command": "pirgano", "args": ["mcp"]}},
    allowed_tools=["mcp__pirgano__*"],
)
```

Also picks up a project `.mcp.json`. Skills come from Claude Code (`.claude/skills/`).
Source: <https://code.claude.com/docs/en/agent-sdk/mcp.md>

## 4b. JS / TS frameworks

### Vercel AI SDK

```ts
import { createMCPClient } from '@ai-sdk/mcp';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

const mcpClient = await createMCPClient({
  transport: new StdioClientTransport({ command: 'pirgano', args: ['mcp'] }),
});
const tools = await mcpClient.tools();
```

Source: <https://ai-sdk.dev/docs/ai-sdk-core/mcp-tools>

### Mastra

```ts
import { MCPClient } from '@mastra/mcp';

export const mcpClient = new MCPClient({
  id: 'pirgano',
  servers: { pirgano: { command: 'pirgano', args: ['mcp'] } },
});
// then: tools: await mcpClient.listTools()
```

Source: <https://mastra.ai/docs/mcp/overview>

### LangChain.js

```ts
import { MCPAdapter } from "@langchain/mcp-adapters";

const adapter = new MCPAdapter({
  servers: { pirgano: { command: "pirgano", args: ["mcp"] } },
});

try {
  const tools = await adapter.listTools();
} finally {
  await adapter.close();
}
```

Note: unlike Python, JS still uses the separate adapter package (v2); `MultiServerMCPClient` / `getTools()` are deprecated aliases.
Source: <https://docs.langchain.com/oss/javascript/langchain/mcp>

### OpenAI Agents SDK (JS)

```ts
import { Agent, MCPServerStdio } from '@openai/agents';

const mcpServer = new MCPServerStdio({ name: 'Pírgano', fullCommand: 'pirgano mcp' });
await mcpServer.connect();
const agent = new Agent({ name: 'Research', instructions: '...', mcpServers: [mcpServer] });
```

`fullCommand` is one string, not command + args.
Source: <https://openai.github.io/openai-agents-js/guides/mcp/>

### VoltAgent

```ts
import { MCPConfiguration } from "@voltagent/core";

const mcpConfig = new MCPConfiguration({
  servers: {
    pirgano: { type: "stdio", command: "pirgano", args: ["mcp"], timeout: 10000 },
  },
});
```

Source: <https://voltagent.dev/docs/agents/mcp/>

## 5. Platforms

### n8n

No stdio: the MCP Client Tool node connects to an endpoint.

```bash
pirgano mcp --http 127.0.0.1:8080
# node URL: http://127.0.0.1:8080/mcp
```

Fallback: the Execute Command node running `pirgano search "{{$json.q}}" --json`.
Source: <https://docs.n8n.io/integrations/builtin/core-nodes/n8n-nodes-langchain.mcpclient>

### Dify

HTTP only ("Only MCP servers with HTTP transport are supported").

```bash
pirgano mcp --http 127.0.0.1:8080
# Tools → MCP Server, URL: http://127.0.0.1:8080/mcp
```

In Docker use `http://host.docker.internal:8080/mcp`. Second option: import the REST API from `pirgano serve` as a Custom Tool.
Source: <https://docs.dify.ai/en/cloud/use-dify/workspace/tools>

### Open WebUI

Native MCP is Streamable HTTP only.

```bash
pirgano mcp --http 127.0.0.1:8080
# Admin → Tools → Connections → + → MCP, URL: http://127.0.0.1:8080/mcp
```

For stdio, bridge it: `uvx mcpo --port 8000 -- pirgano mcp`.
Source: <https://docs.openwebui.com/features/tools/mcp>

### LibreChat

```yaml
# librechat.yaml
mcpServers:
  pirgano:
    type: stdio
    command: pirgano
    args:
      - mcp
    serverInstructions: true
```

Stdio servers must go in `librechat.yaml`; the admin UI cannot hold `command`.
Source: <https://www.librechat.ai/docs/configuration/librechat_yaml/object_structure/mcp_servers>

### LM Studio

Right sidebar → Program tab → Install → Edit `mcp.json`:

```json
{
  "mcpServers": {
    "pirgano": {
      "command": "pirgano",
      "args": ["mcp"]
    }
  }
}
```

Stdio support exists since 0.3.17 b10.
Source: <https://lmstudio.ai/docs/app/mcp>
Caveat: medium confidence on the exact stdio field names — the docs page only prints a remote (`url`) example.

### Jan

Settings → MCP Servers → **+**, then:

- Server Name: `pirgano`
- Command: `pirgano`
- Arguments: `mcp`
- Env: empty

Source: <https://jan.ai/docs/mcp>

### Flowise

Agent node → Add tool → Custom MCP, transport Stdio (command `pirgano`, args `mcp`) or Streamable HTTP to `pirgano mcp --http`. Stored in Flowise's database, no config file.
Hosted Flowise: use HTTP, or a Custom Tool against `pirgano serve`.
Source: <https://docs.flowiseai.com/tutorials/tools-and-mcp>
Caveat: medium confidence — UI-driven, no JSON to copy. Stdio is local-only.

### Spring AI

```yaml
spring:
  ai:
    mcp:
      client:
        stdio:
          connections:
            pirgano:
              command: pirgano
              args:
                - mcp
```

Or an external Claude-Desktop-format file: `spring.ai.mcp.client.stdio.servers-configuration: classpath:mcp-servers.json`.
Source: <https://docs.spring.io/spring-ai/reference/api/mcp/mcp-client-boot-starter-docs.html>

### Rig (Rust)

Pírgano is reachable as `rig::tool::rmcp` / `rig-rmcp`, but the only worked example in the repo uses a Streamable HTTP transport. For stdio you must supply your own rmcp child-process transport (`Command::new("pirgano").arg("mcp")`) and call `.serve(transport)`.

Caveat: low confidence — the exact stdio type names are not written verbatim in Rig's docs. Two verified options instead:
1. Point Rig at HTTP: `pirgano mcp --http 127.0.0.1:8080` with `StreamableHttpClientTransport` (this is the documented example).
2. Shell out: `std::process::Command::new("pirgano").args(["search", q, "--json"])` as a native tool.
Sources: <https://raw.githubusercontent.com/0xPlaygrounds/rig/main/crates/rig-rmcp/README.md>, <https://raw.githubusercontent.com/0xPlaygrounds/rig/main/examples/rmcp/src/main.rs>

## 6. No MCP: use the CLI

### Aider

Aider has no MCP support. Give it the CLI:

```bash
pirgano search "your query" --json
pirgano fetch https://example.com/page
```

Two ways to make it stick:

1. Aider's `/run` executes a command and adds its output to the chat: `/run pirgano search "rust 1.9 release notes"`.
2. Put the instruction in `CONVENTIONS.md` (read automatically) or `.aider.conf.yml` → `read: CONVENTIONS.md`:

```markdown
For web lookups run `pirgano search "…" --json`, for page text `pirgano fetch <url>`.
```

Source: <https://aider.chat/docs/usage/conventions.html>

### Any other agent without MCP

Same recipe: expose the CLI as a tool.

```bash
pirgano search "query" --max-results 8 --json
pirgano fetch URL --max-tokens 3000
pirgano search "place name" --category places --lat 41.40 --lon 2.17
```

Add `--help` to any subcommand for the full flag list. `pirgano config` tells you which sources are live.
