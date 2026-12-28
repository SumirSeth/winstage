# winstage for coding agents

`winstage mcp` gives an agent five tools: `open`, `do`, `look`, `keep` and `close`. They use the same sessions as the commands, so you can look at an agent's app with `winstage look`, and an agent can use a session that you opened.

An agent that can run commands can also do without the server: `winstage --help` is enough to begin.

[Install winstage](../README.md#install) first. The lines below need `winstage` in your `PATH`. If it is not there, write the full path of `winstage.exe` instead.

## Claude Code

```
claude mcp add --scope user winstage -- winstage mcp
claude mcp get winstage
```

The second line shows whether it connects. Without `--scope user`, the server is there for the current project only.

## Codex

```
codex mcp add winstage -- winstage mcp
codex mcp list
```

Or in `~/.codex/config.toml`:

```toml
[mcp_servers.winstage]
command = "winstage"
args = ["mcp"]
tool_timeout_sec = 120
```

Codex waits 60 seconds for a tool if `tool_timeout_sec` is not set. A `do` with several long waits can take more. If the app needs variables of yours that do not arrive, name them in `env_vars`.

## Other programs

Many take this form. Look in the program's own guide for the name of the file.

```json
{
  "mcpServers": {
    "winstage": {
      "command": "winstage",
      "args": ["mcp"]
    }
  }
}
```

## The skill

[The skill](../skills/winstage/SKILL.md) tells an agent when to use winstage and what to do when a check fails. It is one file. Copy its folder in PowerShell, from a checkout of this repository.

For Claude Code:

```powershell
New-Item -ItemType Directory -Force "$HOME\.claude\skills\winstage"
Copy-Item skills\winstage\SKILL.md "$HOME\.claude\skills\winstage"
```

For Codex:

```powershell
New-Item -ItemType Directory -Force "$HOME\.agents\skills\winstage"
Copy-Item skills\winstage\SKILL.md "$HOME\.agents\skills\winstage"
```

To share it with everyone who works on an app, put the folder into `.claude\skills` or `.agents\skills` of the app's repository.

## Good to know

- **Paths**: a relative path starts at the folder in which the server runs, and `keep` saves in the repository of that folder. Full paths always work.
- **Pictures** come as a path. The agent gets the picture itself if it asks with `picture: true`, for several sizes at once, and when a `same:` check fails.
- **The end**: when the agent's program ends or is killed, the sessions that its server opened end too. Those from the command stay.
- **STOP**: if something on your own desktop changes, or cannot be watched, the app is ended and the agent is told to stop and tell you. The server then does nothing but close sessions until it is started again. [What a hidden desktop does not separate](command.md#what-a-hidden-desktop-does-not-separate) says what can reach you.
- **Protocol**: MCP 2026-07-28, and the older 2025-11-25, 2025-06-18 and 2024-11-05.
