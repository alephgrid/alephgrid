// A scripted stand-in for an agent. It uses no AI. It proves that the runner and the scorer work.
//
//   node fake.mjs right|wrong --data-dir DIR [--mcp-config FILE]     (the prompt comes on stdin)
//
// "right" reads the truth file, which no real agent may do. "wrong" fails in five ways in turn:
// a wrong answer, no end, too many tokens, no answer line, a failed exit.

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { Mcp } from "../lib/mcp.mjs";

const [how, ...rest] = process.argv.slice(2);
const option = (k) => { const i = rest.indexOf(k); return i < 0 ? undefined : rest[i + 1]; };
let prompt = "";
for await (const d of process.stdin) prompt += d;
const { questions } = JSON.parse(readFileSync(new URL("../questions.json", import.meta.url), "utf8"));
const index = questions.findIndex((q) => prompt.includes(`Question: ${q.text}`));
if (index < 0) throw new Error("the prompt holds no known question");
const q = questions[index];
const say = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const step = (id, input, output) => say({ type: "step", id, usage: { input, output } });

// Each mode must give exactly what the README promises.
const here = readdirSync(".").sort().join(",");
const config = option("--mcp-config");
if (config) {
  if (here !== "") throw new Error(`the folder should be empty, but holds ${here}`);
  const { url, headers } = JSON.parse(readFileSync(config, "utf8")).mcpServers.alephgrid;
  const mcp = new Mcp(url, headers.Authorization.replace("Bearer ", ""));
  await mcp.start();
  const listed = await mcp.tool("list_workbooks", {});
  if ((listed.workbooks ?? listed.items).length !== 1) throw new Error("the connection should see one workbook");
} else {
  if (!/^orders\.(csv|parquet)(,orders\.parquet)?$/.test(here)) throw new Error(`the folder should hold the data files alone, but holds ${here}`);
  if (process.env.ALEPHGRID_AGENT_TOKEN) throw new Error("the file mode should have no token");
}
say({ type: "env", names: Object.keys(process.env).sort() }); // the names alone: test.mjs looks at them
step("one", 900, 10);
step("one", 1000, 50); // the same step again: counted once

const { answers } = JSON.parse(readFileSync(join(option("--data-dir"), "truth.json"), "utf8"));
const finish = (text, code = 0) => { say({ type: "end", text, usage: { input: 1000, output: 50 } }); process.exitCode = code; };
if (how === "right") {
  finish(`Here is the answer.\nANSWER: ${JSON.stringify(answers[q.id])}`);
} else {
  const no = { number: -1, text: "Nowhere", list: ["a", "b", "c"], set: ["C0"], number_list: [1, 2, 3], not_in_data: "42" }[q.type];
  if (index % 5 === 0) finish(`ANSWER: ${JSON.stringify(no)}`);
  if (index % 5 === 1) setInterval(() => {}, 1000);
  if (index % 5 === 2) { step("two", 1e12, 1); setInterval(() => {}, 1000); }
  if (index % 5 === 3) finish("I could not work it out.");
  if (index % 5 === 4) finish(`ANSWER: ${JSON.stringify(answers[q.id])}`, 3);
}
