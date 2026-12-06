// Lake connections of a space (backlog E6, E10): Iceberg catalogs, S3 Parquet, Lance, and
// warehouses (Athena, Databricks SQL) whose queries run in the warehouse. Owners add, test
// and revoke them; agents read them through MCP (list_lake_connections, query_lake), each read
// pinned and receipted. Postgres connections (track E) are linked into workbooks as tables;
// they may carry a separate write credential, used only to write approved changes back.
// Credentials are sealed on the server and never shown again.

import { http, seg, type SpaceListing } from "./api";
import { withStepUp } from "./agents";
import { confirmDialog, el, formDialog, openModal, refusal, toast } from "./ui";

interface LakeConnection {
  id: string;
  space_id: string;
  name: string;
  config: Record<string, unknown> & { kind: string };
  has_secret: boolean;
  has_write_credential?: boolean;
  created_by: string;
  created_at: number;
}

const KINDS: { value: string; label: string; hint: string }[] = [
  { value: "iceberg_rest", label: "Iceberg REST catalog", hint: "Polaris, Unity Catalog, Nessie, S3 Tables, Glue" },
  { value: "s3", label: "S3 Parquet", hint: "Parquet files under a bucket prefix" },
  { value: "lance", label: "Lance dataset", hint: "s3://…/dataset.lance" },
  { value: "athena", label: "Athena (warehouse)", hint: "queries run in Athena" },
  { value: "databricks_sql", label: "Databricks SQL (warehouse)", hint: "queries run on a SQL warehouse" },
  { value: "postgres", label: "Postgres", hint: "tables linked into workbooks; optional write-back" },
];

const lakeApi = {
  list: (space: string) => http<LakeConnection[]>("GET", `/api/spaces/${seg(space)}/lake`),
  create: (space: string, b: { name: string; config: Record<string, unknown>; secret?: Record<string, string>; write_secret?: Record<string, string> }) => http<LakeConnection>("POST", `/api/spaces/${seg(space)}/lake`, b),
  writeCredential: (space: string, id: string, b: { user?: string; password?: string }) => http<LakeConnection>("PUT", `/api/spaces/${seg(space)}/lake/${seg(id)}/write-credential`, b),
  revoke: (space: string, id: string) => http<void>("DELETE", `/api/spaces/${seg(space)}/lake/${seg(id)}`),
  test: (space: string, id: string) => http<{ listing?: unknown; write_credential?: { ok: boolean; error?: string } }>("POST", `/api/spaces/${seg(space)}/lake/${seg(id)}/test`),
};

/** The fields each kind asks for: `[name, label, hint?]`; `secret:` and `write:` fields are
 *  sealed (`write:` is the Postgres write credential, kept apart from the read one). */
function fieldsOf(kind: string): [string, string, string?][] {
  switch (kind) {
    case "s3": return [["region", "Region", "e.g. us-east-1"], ["bucket", "Bucket"], ["prefix", "Prefix", "optional, e.g. events/"], ["endpoint", "Endpoint", "optional, for MinIO or R2"],
      ["auth", "Credentials", "credential_chain, static or on_behalf_of"], ["role_arn", "Role ARN", "with on_behalf_of"], ["secret:key_id", "Access key id", "with static"], ["secret:secret", "Secret access key", "with static"]];
    case "iceberg_rest": return [["uri", "Catalog URI", "https://…"], ["warehouse", "Warehouse"], ["endpoint_type", "Endpoint type", "rest, s3_tables or glue"], ["region", "Region", "optional"],
      ["auth", "Credentials", "credential_chain, oauth2 or token"], ["oauth2_server_uri", "OAuth2 server URI", "optional"], ["secret:client_id", "Client id", "with oauth2"], ["secret:client_secret", "Client secret", "with oauth2"], ["secret:token", "Token", "with token"]];
    case "lance": return [["uri", "Dataset URI", "s3://bucket/path/data.lance"], ["region", "Region", "optional"], ["auth", "Credentials", "credential_chain or static"], ["secret:key_id", "Access key id", "with static"], ["secret:secret", "Secret access key", "with static"]];
    case "athena": return [["region", "Region"], ["workgroup", "Workgroup", "default primary"], ["catalog", "Catalog", "default AwsDataCatalog"], ["database", "Database"], ["output_location", "Results location", "optional s3://… unless the workgroup sets one"],
      ["auth", "Credentials", "credential_chain, static or on_behalf_of"], ["role_arn", "Role ARN", "with on_behalf_of"], ["secret:key_id", "Access key id", "with static"], ["secret:secret", "Secret access key", "with static"]];
    case "databricks_sql": return [["host", "Workspace host", "….cloud.databricks.com"], ["warehouse_id", "SQL warehouse id"], ["catalog", "Catalog"], ["schema", "Schema"],
      ["auth", "Credentials", "token or on_behalf_of"], ["secret:token", "Token", "a read-only service principal token, with token"]];
    case "postgres": return [["host", "Host", "a host name or IP address, nothing else"], ["port", "Port", "default 5432"], ["database", "Database"],
      ["user", "Read user", "give it SELECT only"], ["secret:secret", "Read password"], ["sslmode", "TLS", "verify-full (default) or disable (needs --allow-private-lake-endpoints)"],
      ["ca_cert", "CA certificate (PEM)", "optional, for a managed service's own CA"],
      ["write_user", "Write user", "optional: used only to write approved changes back"], ["write:secret", "Write password", "with a write user"]];
    default: return [];
  }
}

async function addConnection(space: SpaceListing): Promise<boolean> {
  const pick = await formDialog("Add a lake connection", [
    { name: "kind", label: "Kind", type: "select", options: KINDS.map((k) => ({ value: k.value, label: `${k.label} — ${k.hint}` })) },
  ], "Next");
  if (!pick) return false;
  const kind = pick.kind;
  const fields = fieldsOf(kind);
  const v = await formDialog(`Add ${KINDS.find((k) => k.value === kind)?.label ?? kind}`, [
    { name: "name", label: "Name" },
    ...fields.map(([name, label, hint]) => ({ name, label, hint, type: (name.startsWith("secret:") || name.startsWith("write:") ? "password" : name === "ca_cert" ? "textarea" : "text") as "password" | "text" | "textarea" })),
  ], "Add", async (vals) => {
    const config: Record<string, unknown> = { kind };
    const secret: Record<string, string> = {};
    const write: Record<string, string> = {};
    for (const [name] of fields) {
      const value = (vals[name] ?? "").trim();
      if (!value) continue;
      if (name.startsWith("secret:")) secret[name.slice(7)] = value;
      else if (name.startsWith("write:")) write[name.slice(6)] = value;
      else if (name === "port") config[name] = Number(value);
      else config[name] = value;
    }
    try {
      await withStepUp(() => lakeApi.create(space.id, { name: vals.name.trim(), config, ...(Object.keys(secret).length ? { secret } : {}), ...(Object.keys(write).length ? { write_secret: write } : {}) }));
      return null;
    } catch (e) { return (e as Error).message; }
  });
  return !!v;
}

export function lakeDialog(space: SpaceListing): void {
  const list = el("div", { class: "member-table", role: "table", "aria-label": "Lake connections" });
  const output = el("pre", { class: "mono lake-test", hidden: true });
  const render = async () => {
    let all: LakeConnection[] = [];
    try { all = await lakeApi.list(space.id); } catch (e) { list.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)); return; }
    list.replaceChildren(...(all.length ? all.map((c) => el("div", { class: "member-row", role: "row" },
      el("span", { role: "cell" }, el("strong", {}, c.name), el("span", { class: "muted" }, ` ${KINDS.find((k) => k.value === c.config.kind)?.label ?? c.config.kind}`)),
      el("span", { role: "cell", class: "muted" }, c.config.kind === "postgres"
        ? `${c.has_secret ? "read credential sealed" : "no read password"}${c.has_write_credential ? " · write credential sealed" : ""}`
        : c.has_secret ? "credentials sealed" : String(c.config.auth ?? "")),
      el("span", { role: "cell", class: "agent-actions" },
        el("button", { class: "btn btn-small", type: "button", onclick: async () => {
          output.hidden = false;
          output.textContent = "Testing…";
          try {
            const r = await lakeApi.test(space.id, c.id);
            const write = r.write_credential ? `Write credential: ${r.write_credential.ok ? "signs in" : r.write_credential.error}\n\n` : "";
            output.textContent = write + JSON.stringify(r.listing ?? {}, null, 2);
          } catch (e) { output.textContent = (e as Error).message; }
        } }, "Test"),
        c.config.kind === "postgres" ? el("button", { class: "btn btn-small", type: "button", onclick: async () => {
          const v = await formDialog(`Write credential · ${c.name}`, [
            { name: "user", label: "Write user", value: String(c.config.write_user ?? ""), hint: "Empty removes the write credential; write-back then stops working." },
            { name: "password", label: "Password", type: "password" },
          ], "Save", (vals) => refusal(() => withStepUp(() => lakeApi.writeCredential(space.id, c.id, { user: vals.user.trim() || undefined, password: vals.password || undefined }))));
          if (v) { toast(v.user.trim() ? "Write credential sealed" : "Write credential removed", "success"); await render(); }
        } }, "Write credential…") : null,
        el("button", { class: "btn btn-small", type: "button", onclick: async () => {
          if (!(await confirmDialog(`Revoke “${c.name}”?`, "Agents can no longer read it. Results already made stay.", "Revoke", () => lakeApi.revoke(space.id, c.id)))) return;
          await render();
        } }, "Revoke"))))
      : [el("p", { class: "muted" }, "No lake connections yet.")]));
  };
  const add = el("button", { class: "btn btn-primary", type: "button", onclick: async () => {
    if (await addConnection(space)) { toast("Connection added", "success"); await render(); }
  } }, "Add connection…");
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide" },
    el("h2", {}, `Lake connections · ${space.name}`),
    el("p", { class: "dialog-lede" }, "Data agents may read in place: every read is pinned to a snapshot (or, for warehouses, the engine's query id) and gets a receipt. Use read-only credentials; publishing back goes through review."),
    list, output,
    el("div", { class: "dialog-actions" }, add, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  void render();
}
