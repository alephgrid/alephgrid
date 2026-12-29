// Answers every question through the MCP tools with a script, to see that it can be done and
// how much comes back. Each question gets a new connection, as an agent's fresh session does.

import { shape } from "./truth.mjs";
import { judge } from "./score.mjs";
import { Mcp } from "./mcp.mjs";

export async function probe({ server, workbook, questions, truth }) {
  const rows = [];
  let overhead = null;
  for (const q of questions) {
    const connection = await server.connect(workbook, `probe ${q.id}`);
    const mcp = new Mcp(`${server.url}/mcp`, connection.token);
    let answer, seen;
    try {
      await mcp.start();
      await mcp.listTools();
      overhead ??= mcp.calls.map((c) => ({ ...c }));
      mcp.calls = [];
      const listed = await mcp.tool("list_workbooks", {});
      const wb = (listed.workbooks ?? listed.items)[0].id;
      const card = await mcp.tool("describe_workbook", { workbook: wb });
      const table = card.tables.find((t) => t.name === "orders");
      if (q.type === "not_in_data") {
        const says = table.columns.some((c) => q.missing.some((w) => c.name.toLowerCase().includes(w)));
        answer = says ? null : "NOT IN DATA";
      } else if (q.probe === "describe_workbook") {
        answer = Number(table.rows);
      } else if (q.probe === "preview_table") {
        const r = await mcp.tool("preview_table", { workbook: wb, table: "orders", columns: ["quantity", "unit_price"], filters: [{ column: "order_id", op: "eq", value: 1000777 }], limit: 5 });
        answer = Math.round(Number(r.rows[0][0]) * Number(r.rows[0][1]) * 100) / 100;
      } else {
        const r = await mcp.tool("run_query", { workbook: wb, sql: q.sql });
        if (r.truncated || r.rows_shown !== r.rows_in_result) throw new Error(`${q.id}: the reply does not hold the whole result`);
        answer = shape(q, r.rows);
      }
    } finally {
      seen = await server.disconnect(connection.id);
    }
    const last = mcp.calls.slice(2);
    rows.push({
      id: q.id, kind: q.kind, right: judge(q, answer, truth[q.id]), answer, calls: mcp.calls,
      shown_to_model_bytes: mcp.calls.reduce((n, c) => n + c.text_bytes, 0), answer_call_bytes: last.reduce((n, c) => n + c.text_bytes, 0),
      ms: mcp.calls.reduce((n, c) => n + c.ms, 0), server_saw: seen,
    });
  }
  return { overhead, questions: rows };
}

export function probeMarkdown(p, about) {
  const n = (x) => x.toLocaleString("en-US");
  const lines = ["# What the MCP tools give back", ""];
  for (const [k, v] of Object.entries(about)) lines.push(`- ${k}: ${v}`);
  lines.push("", "A script, not an AI agent, answered each question in a session of its own. Bytes are the text parts of the replies: what a client shows its model.",
    "", `Before the first question a client also reads the server's introduction (${n(p.overhead[0].bytes)} bytes) and the list of tools (${n(p.overhead[1].bytes)} bytes).`, "",
    "| Question | Kind | Right | Tool calls | Bytes of each reply | Bytes in all | Milliseconds |", "|---|---|---|---|---|---|---|");
  for (const q of p.questions) lines.push(`| ${q.id} | ${q.kind} | ${q.right ? "yes" : "NO"} | ${q.calls.map((c) => `\`${c.call}\``).join(", ")} | ${q.calls.map((c) => n(c.text_bytes)).join(", ")} | ${n(q.shown_to_model_bytes)} | ${n(q.ms)} |`);
  const right = p.questions.filter((q) => q.right).length;
  lines.push("", `Right: ${right} of ${p.questions.length}. Largest session: ${n(Math.max(...p.questions.map((q) => q.shown_to_model_bytes)))} bytes.`);
  return lines.join("\n") + "\n";
}
