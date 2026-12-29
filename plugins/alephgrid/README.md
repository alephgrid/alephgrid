# Alephgrid plugin for agents

This plugin sets up an agent to work in your Alephgrid workbooks. It has three parts:

- **Your own Alephgrid**, as the MCP server `alephgrid`. By default it is at `http://127.0.0.1:7878`.
- **The public documentation**, as the MCP server `alephgrid-docs` at `https://alephgrid.dev/mcp`. It only
  reads the documentation and needs no key.
- **A skill** that teaches the agent to describe a workbook first, to read big tables in small pieces, and to
  tell you when a change waits for you.

What an agent reads goes to its model provider, under that provider's terms.

## Before you start

1. Start Alephgrid: `npx alephgrid` or `uvx alephgrid`. See
   [Install and first workbook](https://alephgrid.dev/docs/getting-started/).
2. Open a workbook and choose **Connect agent**, at the top.
3. Choose **Read and edit**, or **Read only**. Then choose **Create key** and copy the key. It starts with
   `agc_`, is shown once and works for 90 days. It covers every workbook in the same space.

## Add it in Claude Code

Type these in Claude Code:

```text
/plugin marketplace add alephgrid/alephgrid
/plugin install alephgrid@alephgrid
```

It asks for two settings:

| Setting | What to give |
|---|---|
| **Alephgrid address** | `http://127.0.0.1:7878`, or your own address. Leave out `/mcp` and the slash at the end |
| **Agent key** | The key you copied |

Then restart Claude Code. `/mcp` shows both servers. Try: "List my Alephgrid workbooks."

If you added a server by hand before, with `claude mcp add`, remove that one: `claude mcp remove alephgrid`.
Otherwise the agent sees the same tools twice.

## Change the address or the key

```text
/plugin configure alephgrid@alephgrid
```

Restart Claude Code after it. Claude Code keeps the key in its secure storage, not in its settings file and
not in this repository.

- **Without a key** the server `alephgrid` cannot connect. Add the key when you have one.
- **Keys work only on the computer that runs Alephgrid,** unless the server was started with
  `--allow-static-agent-tokens-remote`. An agent on another computer signs in with OAuth 2.1, and this plugin
  does not set that up. Add such a server without a key:
  `claude mcp add --transport http alephgrid https://grid.example.com/mcp`.

## Other clients

[examples/mcp.json](examples/mcp.json) has both servers for clients that read an `.mcp.json` file. Copy it to
`.mcp.json` in your project and put your key in place of `YOUR_KEY`. Do not commit a file with a key in it.

A client that starts a program instead can use this for your workbooks. The `alephgrid` program must be
installed:

```json
{
  "mcpServers": {
    "alephgrid": {
      "command": "alephgrid",
      "args": ["mcp", "--url", "http://127.0.0.1:7878"],
      "env": { "ALEPHGRID_AGENT_TOKEN": "YOUR_KEY" }
    }
  }
}
```

The skill is plain Markdown: [SKILL.md](skills/alephgrid-workbooks/SKILL.md).

## Remove it

```text
/plugin uninstall alephgrid@alephgrid
/plugin marketplace remove alephgrid
```

Then remove the key in Alephgrid: open the **Agent** panel, and in its menu **…** choose **Remove its key**.
This ends its access at once.

## More

- [Agents over MCP](https://alephgrid.dev/docs/agents-mcp/): every tool, and what applies at once
- [docs/MCP.md](../../docs/MCP.md): the full reference
