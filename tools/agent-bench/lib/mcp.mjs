// A small MCP client: JSON-RPC over HTTP. It counts the bytes of every reply.

export class Mcp {
  constructor(url, token) { Object.assign(this, { url, token, id: 0, calls: [] }); }

  async rpc(method, params, label = method) {
    const t = performance.now();
    const r = await fetch(this.url, {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json, text/event-stream", authorization: `Bearer ${this.token}`, "mcp-protocol-version": "2025-11-25" },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++this.id, method, params }),
    });
    const text = await r.text();
    const reply = text ? JSON.parse(text) : {};
    if (!r.ok || reply.error) throw new Error(`${label}: ${r.status} ${text.slice(0, 300)}`);
    const result = reply.result;
    // What a client puts in front of the model: the text parts of the reply.
    const shown = Array.isArray(result?.content) ? result.content.reduce((n, c) => n + Buffer.byteLength(c.text ?? ""), 0) : null;
    this.calls.push({ call: label, bytes: Buffer.byteLength(text), text_bytes: shown, ms: Math.round(performance.now() - t) });
    return result;
  }

  start() { return this.rpc("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "alephgrid-agent-bench", version: "1" } }); }
  listTools() { return this.rpc("tools/list", {}); }

  async tool(name, args) {
    let r = await this.rpc("tools/call", { name, arguments: args }, name);
    if (r.isError) throw new Error(`${name}: ${JSON.stringify(r.content).slice(0, 400)}`);
    let data = r.structuredContent ?? JSON.parse(r.content[0].text);
    while (data.job && !data.rows) { // a long query answers with a job
      r = await this.rpc("tools/call", { name: "job_status", arguments: { job: data.job } }, "job_status");
      if (r.isError) throw new Error(`job_status: ${JSON.stringify(r.content).slice(0, 400)}`);
      data = r.structuredContent ?? JSON.parse(r.content[0].text);
      if (!data.rows) await new Promise((ok) => setTimeout(ok, 1000));
    }
    return data;
  }
}
