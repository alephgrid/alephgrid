// Lake connections of a space (backlog E6, E10): Iceberg catalogs, S3 Parquet, Lance, and
// warehouses (Athena, Databricks SQL) whose queries run in the warehouse. Owners add, test
// and revoke them; agents read them through MCP (list_lake_connections, query_lake), each read
// pinned and receipted. Linked connections (track E: Postgres, Snowflake, BigQuery,
// Salesforce, Google Sheets, Excel online) are linked into workbooks as tables; they may carry
// a separate write credential, used only to write approved changes back. Google and Microsoft
// accounts are connected through the server's own OAuth client: the owner consents in a new
// tab. Credentials are sealed on the server and never shown again.

import { http, seg, type SpaceListing } from "./api";
import { withStepUp } from "./agents";
import type { SourceEntry } from "./protocol";
import { confirmDialog, el, formDialog, openModal, refusal, toast } from "./ui";
import { READ_ONLY_KINDS } from "./sources";

export interface LakeConnection {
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
  { value: "mysql", label: "MySQL", hint: "MySQL or MariaDB; tables linked into workbooks, read only" },
  { value: "redshift", label: "Redshift", hint: "tables linked into workbooks, read only; not tried with a real cluster yet" },
  { value: "snowflake", label: "Snowflake", hint: "tables linked into workbooks; optional write-back" },
  { value: "bigquery", label: "BigQuery", hint: "tables linked into workbooks; optional write-back" },
  { value: "salesforce", label: "Salesforce", hint: "objects linked into workbooks; optional write-back" },
  { value: "google_sheets", label: "Google Sheets", hint: "one spreadsheet; cell ranges linked as tables" },
  { value: "excel_online", label: "Excel online", hint: "one workbook in OneDrive or SharePoint; cell ranges linked as tables" },
];

/** Kinds whose tables are linked into workbooks (and may be written back). */
const LINKED = new Set(["postgres", "mysql", "redshift", "snowflake", "bigquery", "salesforce", "google_sheets", "excel_online"]);

export const lakeApi = {
  list: (space: string) => http<LakeConnection[]>("GET", `/api/spaces/${seg(space)}/lake`),
  create: (space: string, b: { name: string; config: Record<string, unknown>; secret?: Record<string, string>; write_secret?: Record<string, string> }) => http<LakeConnection>("POST", `/api/spaces/${seg(space)}/lake`, b),
  /** Try settings before they are kept: what they can read. Nothing is stored. */
  testNew: (space: string, b: { config: Record<string, unknown>; secret?: Record<string, string> }) => http<{ listing: SourceEntry[] }>("POST", `/api/spaces/${seg(space)}/lake/test`, b),
  writeCredential: (space: string, id: string, b: { user?: string; password?: string; secret?: Record<string, string> }) => http<LakeConnection>("PUT", `/api/spaces/${seg(space)}/lake/${seg(id)}/write-credential`, b),
  oauthStart: (space: string, id: string, purpose: "read" | "write") => http<{ url: string }>("POST", `/api/spaces/${seg(space)}/lake/${seg(id)}/oauth/start`, { purpose }),
  revoke: (space: string, id: string) => http<void>("DELETE", `/api/spaces/${seg(space)}/lake/${seg(id)}`),
  test: (space: string, id: string) => http<{ listing?: unknown; write_credential?: { ok: boolean; error?: string } }>("POST", `/api/spaces/${seg(space)}/lake/${seg(id)}/test`),
};

/** The fields each kind asks for: `[name, label, hint?]`; `secret:` and `write:` fields are
 *  sealed (`write:` is the write credential, kept apart from the read one). */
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
    case "mysql":
    case "redshift": return [["host", "Host", "a host name or IP address, nothing else"], ["port", "Port", kind === "mysql" ? "default 3306" : "default 5439"], ["database", "Database"],
      ["user", "Read user", "give it SELECT only"], ["secret:secret", "Read password"], ["sslmode", "TLS", "verify-full (default) or disable (needs --allow-private-lake-endpoints)"],
      ["ca_cert", "CA certificate (PEM)", "optional, for a managed service's own CA"]];
    case "snowflake": return [["account", "Account identifier", "orgname-account, or a locator such as xy12345.us-east-2.aws"], ["warehouse", "Warehouse"], ["database", "Database"], ["role", "Role", "optional"],
      ["auth", "Read credential", "key_pair, pat or on_behalf_of (each person reads as themselves)"], ["user", "Read user", "with key_pair or pat; give it SELECT only"],
      ["secret:secret", "Read private key (PEM)", "with key_pair, unencrypted PKCS#8"], ["secret:token", "Read programmatic access token", "with pat"],
      ["write_user", "Write user", "optional: used only to write approved changes back"], ["write_auth", "Write credential", "key_pair (default) or pat"], ["write_role", "Write role", "optional"],
      ["write:secret", "Write private key (PEM)", "with key_pair"], ["write:token", "Write programmatic access token", "with pat"]];
    case "bigquery": return [["project", "Project id"], ["location", "Location", "default US"], ["auth", "Read credential", "service_account or on_behalf_of (each person reads as themselves)"],
      ["workload_identity_provider", "Workload identity provider", "with on_behalf_of: //iam.googleapis.com/projects/…/providers/…"], ["impersonate", "Service account to act as", "optional, with on_behalf_of"],
      ["secret:secret", "Read service account key (JSON)", "with service_account; give it read access only"], ["write:secret", "Write service account key (JSON)", "optional: used only to write approved changes back"]];
    case "salesforce": return [["instance", "My Domain host", "acme.my.salesforce.com"], ["api_version", "API version", "default 62.0"], ["auth", "Credential", "jwt_bearer or client_credentials"],
      ["login_host", "Login host", "optional: login.salesforce.com or test.salesforce.com"], ["user", "Read user", "with jwt_bearer: the username"],
      ["secret:client_id", "Consumer key"], ["secret:secret", "Private key (PEM)", "with jwt_bearer"], ["secret:client_secret", "Consumer secret", "with client_credentials"],
      ["write_user", "Write user", "optional, with jwt_bearer: used only to write approved changes back"], ["write:client_id", "Write consumer key", "optional"], ["write:secret", "Write private key (PEM)", "with jwt_bearer"], ["write:client_secret", "Write consumer secret", "with client_credentials"]];
    case "google_sheets": return [["spreadsheet_id", "Spreadsheet id", "from its address: …/spreadsheets/d/<id>/edit"], ["auth", "Credential", "oauth (connect a Google account next) or service_account"],
      ["secret:secret", "Read service account key (JSON)", "with service_account"], ["write:secret", "Write service account key (JSON)", "optional, with service_account"]];
    case "excel_online": return [["drive", "Drive", "me (default) or a drive id"], ["item_id", "Workbook item id"], ["auth", "Credential", "oauth (connect a Microsoft account next)"]];
    default: return [];
  }
}

/** Fields that hold several lines: a CA certificate, a private key, a service account key. */
const multiline = (name: string, label: string) => name === "ca_cert" || /private key|\(json\)/i.test(label);

async function addConnection(space: SpaceListing): Promise<boolean> {
  const pick = await formDialog("Add a lake connection", [
    { name: "kind", label: "Kind", type: "select", options: KINDS.map((k) => ({ value: k.value, label: `${k.label} — ${k.hint}` })) },
  ], "Next");
  if (!pick) return false;
  const kind = pick.kind;
  const fields = fieldsOf(kind);
  const v = await formDialog(`Add ${KINDS.find((k) => k.value === kind)?.label ?? kind}`, [
    { name: "name", label: "Name" },
    ...fields.map(([name, label, hint]) => ({ name, label, hint, type: (multiline(name, label) ? "textarea" : name.startsWith("secret:") || name.startsWith("write:") ? "password" : "text") as "password" | "text" | "textarea" })),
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

/** Connect a Google or Microsoft account: the provider's consent page opens in a new tab and
 *  sends the owner back to the server, which seals the refresh token. */
async function connectAccount(space: SpaceListing, c: LakeConnection, purpose: "read" | "write"): Promise<void> {
  const r = await withStepUp(() => lakeApi.oauthStart(space.id, c.id, purpose));
  window.open(r.url, "_blank", "noopener");
  toast("Finish in the new tab, then press Test here.", "info", 8000);
}

/** The write credential dialog of each linked kind. */
async function writeCredentialDialog(space: SpaceListing, c: LakeConnection): Promise<boolean> {
  const kind = c.config.kind;
  const withUser = kind === "postgres" || kind === "snowflake" || (kind === "salesforce" && c.config.auth === "jwt_bearer");
  const fields: { name: string; label: string; type?: "password" | "textarea" | "text"; value?: string; hint?: string }[] = [];
  if (withUser) fields.push({ name: "user", label: "Write user", value: String(c.config.write_user ?? ""), hint: "Empty removes the write credential; write-back then stops working." });
  if (kind === "postgres") fields.push({ name: "password", label: "Password", type: "password" });
  if (kind === "snowflake") fields.push({ name: "secret", label: "Private key (PEM) or programmatic access token", type: "textarea", hint: `As the connection's write credential kind (${String(c.config.write_auth ?? "key_pair")}).` });
  if (kind === "bigquery" || kind === "google_sheets") fields.push({ name: "secret", label: "Service account key (JSON)", type: "textarea", hint: "Empty removes the write credential." });
  if (kind === "salesforce") {
    fields.push({ name: "client_id", label: "Consumer key" });
    fields.push(c.config.auth === "jwt_bearer" ? { name: "secret", label: "Private key (PEM)", type: "textarea" } : { name: "client_secret", label: "Consumer secret", type: "password" });
  }
  const v = await formDialog(`Write credential · ${c.name}`, fields, "Save", (vals) => refusal(() => withStepUp(() => {
    const user = (vals.user ?? "").trim() || undefined;
    if (kind === "postgres") return lakeApi.writeCredential(space.id, c.id, { user, password: vals.password || undefined });
    const secret: Record<string, string> = {};
    if (vals.secret?.trim()) secret[kind === "snowflake" && c.config.write_auth === "pat" ? "token" : "secret"] = vals.secret.trim();
    if (vals.client_id?.trim()) secret.client_id = vals.client_id.trim();
    if (vals.client_secret) secret.client_secret = vals.client_secret;
    return lakeApi.writeCredential(space.id, c.id, { user, ...(Object.keys(secret).length ? { secret } : {}) });
  })));
  return !!v;
}

export function lakeDialog(space: SpaceListing): void {
  const list = el("div", { class: "member-table", role: "table", "aria-label": "Lake connections" });
  const output = el("pre", { class: "mono lake-test", hidden: true });
  const render = async () => {
    let all: LakeConnection[] = [];
    try { all = await lakeApi.list(space.id); } catch (e) { list.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)); return; }
    list.replaceChildren(...(all.length ? all.map((c) => {
      const kind = c.config.kind;
      const account = (kind === "google_sheets" || kind === "excel_online") && c.config.auth === "oauth";
      return el("div", { class: "member-row", role: "row" },
        el("span", { role: "cell" }, el("strong", {}, c.name), el("span", { class: "muted" }, ` ${KINDS.find((k) => k.value === kind)?.label ?? kind}`)),
        el("span", { role: "cell", class: "muted" }, LINKED.has(kind)
          ? `${c.has_secret ? (account ? "account connected" : "read credential sealed") : (account ? "no account connected" : c.config.auth === "on_behalf_of" ? "reads as each person" : "no read credential")}${c.has_write_credential ? " · write credential sealed" : ""}`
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
          account ? el("button", { class: "btn btn-small", type: "button", title: "Read access: the provider's consent opens in a new tab", onclick: async () => {
            try { await connectAccount(space, c, "read"); } catch (e) { toast((e as Error).message, "error"); }
          } }, c.has_secret ? "Reconnect account…" : "Connect account…") : null,
          account ? el("button", { class: "btn btn-small", type: "button", title: "Write access, used only to write approved changes back", onclick: async () => {
            try { await connectAccount(space, c, "write"); } catch (e) { toast((e as Error).message, "error"); }
          } }, c.has_write_credential ? "Reconnect for write-back…" : "Connect for write-back…") : null,
          LINKED.has(kind) && !account && !READ_ONLY_KINDS.has(kind) ? el("button", { class: "btn btn-small", type: "button", onclick: async () => {
            if (await writeCredentialDialog(space, c)) { toast("Write credential saved", "success"); await render(); }
          } }, "Write credential…") : null,
          el("button", { class: "btn btn-small", type: "button", onclick: async () => {
            if (!(await confirmDialog(`Revoke “${c.name}”?`, "Agents can no longer read it. Results already made stay.", "Revoke", () => lakeApi.revoke(space.id, c.id)))) return;
            await render();
          } }, "Revoke")));
    })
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
