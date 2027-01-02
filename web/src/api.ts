import { Acts } from "./acts";
import type { Sent } from "./aim";
import { nextTurn } from "./cache";
import { RevisionTracker } from "./revisions";
import type { AssistantSettings, ComputeProfile, ErrorCode, ProfileChoice, RuntimeRequest, RuntimeStatus, SheetsExported } from "./protocol";
import type {
  AgentActivity, AgentConnection, AgentProposal, AgentReadUsage, Label,
  AuditEvent, AuthMode, ImportProblem, ImportRequest, Imported, Invite, JobStatus, MemberKind, Org, OrgMember, OrgRole, OpName,
  PublicUser, Results, ServerEvent, SheetInfo, Space, SpaceMember, SpaceRole, TableInfo, Token, UploadCreated, UploadPreview,
  WorkbookListing, WorkbookMeta, WorkbookPatch, WorkbookPreview, QuotaLimits, SpaceUsage, LibraryEntry, LibraryKind, SavedQuery, SavedView, WorkbookFunction,
} from "./types";

/** What an agent connection may read: its highest column label and its daily read budget (0: no limit; null: the server's default). */
/** What to change of a connection. `scopes` can only lose some. */
export type AgentLimits = { scopes?: string[]; max_label?: Label; read_rows_per_day?: number | null; read_bytes_per_day?: number | null };

/** A space as listed for the signed-in principal. */
export type SpaceListing = { id: string; name: string; org_id: string; org_name: string | null; created_at: number; role: SpaceRole; publish_role: SpaceRole; public_receipt_names?: boolean };

/** A sign-in session as the device list shows it. */
export type SessionListing = { id: string; created_at: number; expires_at: number; auth_time: number; last_seen: number; amr: string; ua_label?: string; current: boolean };

/** Whether an error asks the person to confirm it is them (step-up, `step_up_required`). */
export function needsStepUp(e: unknown): boolean {
  return e instanceof HttpError && e.status === 403 && /^confirm it is you/i.test(e.message);
}

/** Who is signed in (`/api/me`). */
export type Me = {
  kind: "local" | "local_reader" | "user" | "token";
  user?: PublicUser;
  instance_admin: boolean;
  orgs: { org: Org; role: OrgRole }[];
  expires_at?: number;
};

export type InviteInfo = {
  email: string; organization: string | null; space: string | null; org_role: OrgRole; space_role: SpaceRole | null;
  expires_at: number; existing_user: boolean; sso: boolean;
};

export class HttpError extends Error {
  constructor(public status: number, message: string, public problem?: ImportProblem) {
    super(message);
  }
}

/** Opening the workbook failed on the server: incompatible (409), held by another process (423), no capacity or startup failed (503). */
export function isRuntimeFailure(e: unknown): e is HttpError {
  return e instanceof HttpError && (e.status === 409 || e.status === 423 || e.status === 503);
}

/** Where this origin keeps the local session secret (`--auth local`, see auth/local.rs). */
const LOCAL_KEY = "ag.local";

/** Call `run` when another window of this browser opens the server again (a new session). */
export function onLocalSession(run: () => void): () => void {
  const heard = (e: StorageEvent) => { if (e.key === LOCAL_KEY && e.newValue) run(); };
  window.addEventListener("storage", heard);
  return () => window.removeEventListener("storage", heard);
}

/** The local session secret, if this browser holds one. */
export function localSecret(): string | null {
  try { return localStorage.getItem(LOCAL_KEY); } catch { return null; }
}

/** Headers that carry the local session. */
function localHeaders(): Record<string, string> {
  const s = localSecret();
  // X-Alephgrid-CSRF: a cross-site form cannot set it, so cookie-authenticated changes carry it (auth/csrf.rs).
  return s ? { "X-Alephgrid-Local": s, "X-Alephgrid-CSRF": "1" } : { "X-Alephgrid-CSRF": "1" };
}

/**
 * Redeem a launch ticket the server put in the address (`#launch=…`, from the page it opened or
 * from `alephgrid open`) for the local session. The ticket leaves the address bar first. True
 * when this page was opened that way.
 */
export async function redeemLaunch(): Promise<boolean> {
  const m = location.hash.match(/(?:^#|&)launch=([^&]+)/);
  if (!m) return false;
  history.replaceState(null, "", location.pathname + location.search);
  try {
    const res = await fetch("/api/auth/local/redeem", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ticket: decodeURIComponent(m[1]) }),
    });
    if (!res.ok) return false;
    const body = await res.json() as { secret: string };
    try { localStorage.setItem(LOCAL_KEY, body.secret); } catch { /* storage refused: this window only reads */ }
    return true;
  } catch { return false; /* offline: this window only reads */ }
}

/** A JSON request; a failure throws HttpError with the server's message. */
export async function http<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    headers: { ...(body ? { "Content-Type": "application/json" } : {}), ...localHeaders() },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!res.ok) {
    let msg = res.statusText;
    let problem: ImportProblem | undefined;
    try {
      const body = await res.json();
      msg = body.error ?? msg;
      problem = body.problem;
    } catch { /* not json */ }
    throw new HttpError(res.status, msg, problem);
  }
  if (res.status === 204) return undefined as T;
  return res.json();
}

/**
 * Download a file the server makes (an evidence pack, a report) with this window's
 * credentials, under the name the server gives. Returns the response's headers.
 */
export async function downloadFile(path: string, fallbackName: string): Promise<Headers> {
  const res = await fetch(path, { headers: localHeaders() });
  if (!res.ok) {
    let msg = res.statusText;
    try { msg = (await res.json()).error ?? msg; } catch { /* not json */ }
    throw new HttpError(res.status, msg);
  }
  const name = /filename="([^"]+)"/.exec(res.headers.get("content-disposition") ?? "")?.[1] ?? fallbackName;
  const url = URL.createObjectURL(await res.blob());
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return res.headers;
}

/** Thrown for an id that is not a plain path segment (SEC.06). */
class BadId extends Error {}

/**
 * An id from the server, as one URL path segment. Ids are `[A-Za-z0-9_-]{1,64}`; anything
 * else (`..`, a slash) is refused so it cannot retarget a request (SEC.06).
 */
const ID = /^[A-Za-z0-9_-]{1,64}$/;
const isId = (id: string): boolean => ID.test(id);
export function seg(id: string | number): string {
  const s = String(id);
  if (!ID.test(s)) throw new BadId(`invalid id ${JSON.stringify(s).slice(0, 80)}`);
  return encodeURIComponent(s);
}

/** What `POST /api/tour/sample` made. */
export interface TourSample {
  workbook: string;
  workbook_name: string;
  space: string;
  space_name: string;
  changeset: string;
  state: string;
  agent: string;
  self_approval: boolean;
  /** The person's sample workbook from an earlier tour was used again. */
  reused?: boolean;
  review_path: string;
}

export const api = {
  config: () => http<{
    version: string; auth: AuthMode; setup_required: boolean; sso: { label: string } | null; allow_sql: boolean; sheet_copy_rows?: number;
    max_message_bytes?: number; max_upload_bytes?: number; max_edit_cells?: number; profiles?: ComputeProfile[];
    /** Whether Python functions can run on this server; `reason` when not: no runtime was set up, or it did not start. */
    python?: { available: boolean; version?: string; reason?: "not_set_up" | "failed" };
    /** Feature groups to show (features.ts), as the operator chose them. */
    features?: string[];
    /** The built-in assistant may be used on this server. */
    assistant?: boolean;
  }>("GET", "/api/config"),
  me: () => http<Me>("GET", "/api/me"),
  login: (email: string, password: string) => http<Me>("POST", "/api/auth/login", { email, password }),
  /** Ends this browser's session; `logout_url` is where to sign out of the identity provider too. */
  logout: () => http<{ logout_url?: string } | undefined>("POST", "/api/auth/logout"),
  setup: (code: string, email: string, name: string, password: string) => http<Me>("POST", "/api/auth/setup", { code, email, name, password }),
  changePassword: (current: string, next: string) => http<void>("POST", "/api/me/password", { current, new: next }),
  reauth: (password: string) => http<void>("POST", "/api/auth/reauth", { password }),
  mySessions: () => http<SessionListing[]>("GET", "/api/me/sessions"),
  endSession: (id: string) => http<void>("DELETE", `/api/me/sessions/${seg(id)}`),
  endOtherSessions: () => http<void>("DELETE", "/api/me/sessions?others=1"),
  lookupInvite: (code: string) => http<InviteInfo>("POST", "/api/invites/lookup", { code }),
  acceptInvite: (code: string, name: string, password: string) => http<Me>("POST", "/api/invites/accept", { code, name, password }),
  // A listing entry whose id is not a plain segment is dropped, never linked (SEC.06).
  /** The first cells of a workbook's first sheet, or null. Asking does not open the workbook. */
  thumbnail: (id: string) => http<WorkbookPreview | null>("GET", `/api/workbooks/${seg(id)}/thumbnail`),
  list: () => http<WorkbookListing[]>("GET", "/api/workbooks").then((ws) => ws.filter((w) => isId(w.id))),
  create: (name: string, space?: string | null) => http<WorkbookMeta>("POST", "/api/workbooks", { name, space: space ?? null }),
  get: (id: string) => http<{ workbook: WorkbookMeta; role: SpaceRole; tables: TableInfo[]; sheets: SheetInfo[] }>("GET", `/api/workbooks/${seg(id)}`),
  update: (id: string, patch: WorkbookPatch) =>
    http<WorkbookMeta>("PATCH", `/api/workbooks/${seg(id)}`, patch),
  rename: (id: string, name: string) => http<WorkbookMeta>("PATCH", `/api/workbooks/${seg(id)}`, { name }),
  duplicate: (id: string) => http<WorkbookMeta>("POST", `/api/workbooks/${seg(id)}/duplicate`),
  /** Moves the workbook to the trash. */
  remove: (id: string) => http<void>("DELETE", `/api/workbooks/${seg(id)}`),
  trash: () => http<WorkbookListing[]>("GET", "/api/trash").then((ws) => ws.filter((w) => isId(w.id))),
  restore: (id: string) => http<WorkbookMeta>("POST", `/api/trash/${seg(id)}/restore`),
  purge: (id: string) => http<void>("DELETE", `/api/trash/${seg(id)}`),
  emptyTrash: () => http<void>("DELETE", "/api/trash"),
  spaces: () => http<SpaceListing[]>("GET", "/api/spaces"),
  createSpace: (name: string, org?: string) => http<Space>("POST", "/api/spaces", { name, org: org ?? null }),
  renameSpace: (id: string, name: string) => http<Space>("PATCH", `/api/spaces/${seg(id)}`, { name }),
  removeSpace: (id: string) => http<void>("DELETE", `/api/spaces/${seg(id)}`),
  spaceMembers: (id: string) => http<SpaceMember[]>("GET", `/api/spaces/${seg(id)}/members`),
  setSpaceMember: (id: string, kind: MemberKind, principal: string, role: SpaceRole) =>
    http<void>("PUT", `/api/spaces/${seg(id)}/members`, { kind, principal, role }),
  removeSpaceMember: (id: string, kind: MemberKind, principal: string) =>
    http<void>("DELETE", `/api/spaces/${seg(id)}/members/${seg(kind)}/${encodeURIComponent(principal)}`),
  tokens: (space: string) => http<Token[]>("GET", `/api/spaces/${seg(space)}/tokens`),
  createToken: (space: string, name: string, role: SpaceRole, days: number) =>
    http<{ token: Token; secret: string }>("POST", `/api/spaces/${seg(space)}/tokens`, { name, role, days }),
  revokeToken: (space: string, token: string) => http<void>("DELETE", `/api/spaces/${seg(space)}/tokens/${seg(token)}`),
  /** The person's own settings of the built-in assistant. The key itself never comes back. */
  assistant: () => http<AssistantSettings>("GET", "/api/assistant"),
  setAssistantKey: (provider: string, key: string, model: string) => http<AssistantSettings>("PUT", `/api/assistant/keys/${seg(provider)}`, { key, model }),
  removeAssistantKey: (provider: string) => http<AssistantSettings>("DELETE", `/api/assistant/keys/${seg(provider)}`),
  setAssistantModel: (model: string) => http<AssistantSettings>("PUT", "/api/assistant/model", { model }),
  agents: () => http<AgentConnection[]>("GET", "/api/agents"),
  /** With the connections of people's built-in assistants. */
  agentsAndAssistants: () => http<AgentConnection[]>("GET", "/api/agents?assistants=true"),
  /** The guided tour's sample: a small workbook and a pending change from the built-in Sample
   *  agent (docs/DESIGN.md, "Guided tour"). `self_approval`: it went into a space of the person's own where
   *  they may approve it (accounts mode). */
  tourSample: () => http<TourSample>("POST", "/api/tour/sample"),
  /** Without `scopes` the server gives read and propose; without a space, the default one. */
  createAgent: (name: string, space: string | null, workbooks: string[] | null, days: number, limits: AgentLimits & { scopes?: string[] } = {}) =>
    http<{ connection: AgentConnection; secret: string }>("POST", "/api/agents", { name, days, ...(space ? { space } : {}), ...(workbooks ? { workbooks } : {}), ...limits }),
  /** Change what a connection may read (its label, its daily read budget; `null` budget: the server's default). */
  updateAgent: (id: string, limits: AgentLimits) => http<AgentConnection>("PATCH", `/api/agents/${seg(id)}`, limits),
  agentUsage: (id: string) => http<AgentReadUsage>("GET", `/api/agents/${seg(id)}/usage`),
  /** A headless agent: bind a client's public key (JWK) to a grant; it signs assertions for 1-hour tokens. */
  createKeyClient: (b: { name: string; space: string; workbooks?: string[]; scopes: string[]; days: number; jwk: unknown; dpop?: boolean }) =>
    http<{ client_id: string; alg: string; connection: AgentConnection; token_endpoint: string; dpop: boolean }>("POST", "/api/agents/key-clients", b),
  revokeAgent: (id: string) => http<void>("DELETE", `/api/agents/${seg(id)}`),
  agentActivity: (id: string) => http<AgentActivity[]>("GET", `/api/agents/${seg(id)}/activity`),
  agentProposals: (id: string) => http<AgentProposal[]>("GET", `/api/agents/${seg(id)}/proposals`),
  decideProposal: (id: string, proposal: string, approve: boolean) => http<AgentProposal>("POST", `/api/agents/${seg(id)}/proposals/${seg(proposal)}`, { approve }),
  orgMembers: (org: string) => http<OrgMember[]>("GET", `/api/orgs/${seg(org)}/members`),
  setOrgRole: (org: string, user: string, role: OrgRole) => http<void>("PATCH", `/api/orgs/${seg(org)}/members/${seg(user)}`, { role }),
  removeOrgMember: (org: string, user: string) => http<void>("DELETE", `/api/orgs/${seg(org)}/members/${seg(user)}`),
  invites: (org: string) => http<Invite[]>("GET", `/api/orgs/${seg(org)}/invites`),
  invite: (org: string, email: string, org_role: OrgRole, space: string | null, space_role: SpaceRole | null, days = 7) =>
    http<{ invite: Invite; code: string; path: string }>("POST", `/api/orgs/${seg(org)}/invites`, { email, org_role, space, space_role, days }),
  revokeInvite: (org: string, invite: string) => http<void>("DELETE", `/api/orgs/${seg(org)}/invites/${seg(invite)}`),
  audit: (org: string, before?: number) => http<AuditEvent[]>("GET", `/api/orgs/${seg(org)}/audit${before ? `?before=${before}` : ""}`),
  library: (space: string) => http<LibraryEntry[]>("GET", `/api/spaces/${seg(space)}/library`),
  publishToLibrary: (space: string, workbook: string, kind: LibraryKind, object: string) =>
    http<LibraryEntry>("POST", `/api/spaces/${seg(space)}/library`, { workbook, kind, object }),
  changeLibraryEntry: (space: string, entry: string, patch: { name?: string; retired?: boolean }) =>
    http<void>("PATCH", `/api/spaces/${seg(space)}/library/${seg(entry)}`, patch),
  useLibraryEntry: (workbook: string, entry: string) => http<{ result: unknown; revision: number }>("POST", `/api/workbooks/${seg(workbook)}/library`, { entry }),
  shareable: (workbook: string) => http<{ queries: SavedQuery[]; views: SavedView[]; functions: WorkbookFunction[] }>("GET", `/api/workbooks/${seg(workbook)}/shareable`),
  setPublishRole: (space: string, role: SpaceRole) => http<Space>("PATCH", `/api/spaces/${seg(space)}`, { publish_role: role }),
  setPublicReceiptNames: (space: string, on: boolean) => http<Space>("PATCH", `/api/spaces/${seg(space)}`, { public_receipt_names: on }),
  usage: (org: string) => http<SpaceUsage[]>("GET", `/api/orgs/${seg(org)}/usage`),
  setQuota: (space: string, limits: QuotaLimits) => http<SpaceUsage | null>("PUT", `/api/spaces/${seg(space)}/quota`, limits),
  setSpaceProfiles: (space: string, profiles: string[]) => http<SpaceUsage | null>("PUT", `/api/spaces/${seg(space)}/profiles`, { profiles }),
  /** The workbook's compute; starts nothing. */
  runtime: (id: string) => http<RuntimeStatus>("GET", `/api/workbooks/${seg(id)}/runtime`),
  runtimeAction: (id: string, req: RuntimeRequest) => http<RuntimeStatus>("POST", `/api/workbooks/${seg(id)}/runtime`, req),
  profiles: (id: string) => http<ProfileChoice[]>("GET", `/api/workbooks/${seg(id)}/profiles`),
  setUserDisabled: (user: string, disabled: boolean) => http<PublicUser | null>("PATCH", `/api/users/${seg(user)}`, { disabled }),
  previewUpload: (id: string, upload: string, req: ImportRequest) =>
    http<UploadPreview>("POST", `/api/workbooks/${seg(id)}/uploads/${seg(upload)}/preview`, req),
  importUpload: (id: string, upload: string, req: ImportRequest) =>
    http<Imported>("POST", `/api/workbooks/${seg(id)}/uploads/${seg(upload)}/import`, req),
  cancelUpload: (id: string, upload: string) => http<void>("DELETE", `/api/workbooks/${seg(id)}/uploads/${seg(upload)}`),
  jobStatus: (id: string, job: string) => http<JobStatus>("GET", `/api/workbooks/${seg(id)}/jobs/${seg(job)}`),
  cancelJob: (id: string, job: string) => http<void>("DELETE", `/api/workbooks/${seg(id)}/jobs/${seg(job)}`),
  // Downloads are authorized by the session cookie; no secret goes into these URLs.
  /** `tables`: every table becomes a sheet too (live formulas where a calculated column reads
   *  only its own row); importing the file here makes them tables again. The file waits on the
   *  server and is fetched once with `downloadUrl`. */
  prepareXlsx(id: string, tables = false, ods = false): Promise<SheetsExported> {
    return http("GET", `/api/workbooks/${seg(id)}/export.${ods ? "ods" : "xlsx"}?prepare=1${tables ? "&tables=1" : ""}`);
  },
  /** A finished `export_query` or `prepareXlsx` file; it can be downloaded once. */
  downloadUrl(id: string, download: string): string {
    return `/api/workbooks/${seg(id)}/downloads/${seg(download)}`;
  },
  /** Write the rows of a table's view to a file, to be fetched once with `downloadUrl`. */
  prepareExport(id: string, spec: unknown, format: string): Promise<SheetsExported> {
    const q = new URLSearchParams({ spec: JSON.stringify(spec), format, prepare: "1" });
    return http("GET", `/api/workbooks/${seg(id)}/export?${q}`);
  },
};

/** Stage a file for preview (nothing is imported yet). `abort()` stops the upload. */
export function stageUpload(
  workbookId: string,
  file: File,
  onProgress: (fraction: number) => void,
): { done: Promise<UploadCreated>; abort: () => void } {
  const xhr = new XMLHttpRequest();
  const done = new Promise<UploadCreated>((resolve, reject) => {
    xhr.open("POST", `/api/workbooks/${seg(workbookId)}/uploads?filename=${encodeURIComponent(file.name)}`);
    for (const [k, v] of Object.entries(localHeaders())) xhr.setRequestHeader(k, v);
    xhr.upload.onprogress = (e) => e.lengthComputable && onProgress(e.loaded / e.total);
    xhr.onload = () => {
      let body: (UploadCreated & { error?: string; problem?: ImportProblem }) | null = null;
      try { body = JSON.parse(xhr.responseText); } catch { /* ignore */ }
      if (xhr.status >= 200 && xhr.status < 300) resolve(body as UploadCreated);
      else reject(new HttpError(xhr.status, body?.error ?? `upload failed (${xhr.status})`, body?.problem));
    };
    xhr.onerror = () => reject(new Error("upload failed: network error"));
    xhr.onabort = () => reject(new DOMException("upload cancelled", "AbortError"));
    xhr.send(file);
  });
  return { done, abort: () => xhr.abort() };
}

/** Operations that change nothing: never given a mutation id, retried when the server is busy.
 *  Keep in step with the reads (`(false, _)`) of classify() in crates/alephgrid-server/src/ws.rs. */
const READS = new Set<OpName>([
  "tables", "open_view", "update_view", "view_info", "close_view", "fetch", "stats", "query", "sheets", "sheet_fetch", "sheet_table_fetch",
  "calculation", "book_links",
  "table_rule_values", "table_rule_marks", "table_totals", "sheet_slicers", "sheet_pivots", "table_uses", "pivot_columns", "pivot_items", "pivot_rows",
  "view_records", "area_read", "area_stats", "area_edge",
  "analyze", "analyses", "replace_preview", "sheet_replace_preview", "presentation", "functions", "function_usage", "test_function", "saved_views", "history", "steps", "agent_feed", "cancel", "schema", "saved_queries", "query_versions", "materialized",
  "sheet_names", "comments", "sheet_layout", "sheet_charts", "table_buckets", "table_points", "table_boxes", "chart_cells", "chart_templates", "sheet_rules", "sheet_rule_list", "sheet_locks", "sheet_outline", "sheet_format_preview", "sheet_cell_styles", "sheet_shows", "sheet_page_setup", "sheet_links", "goal_seek", "sheet_data_tables", "sheet_scenarios", "solve", "solve_progress", "solve_stop", "sheet_flash_fill", "sheet_images", "sheet_shapes", "sheet_rule_check", "comment_people", "image_data", "sheet_notes", "sheet_sparklines", "sheet_trace", "count_repeats", "preview_split", "sheet_rule_problems", "sheet_rule_scales", "hidden_sheets", "column_values", "view_sql", "find_in_view", "sheet_find", "sheet_find_all",
  "sheet_cell_detail", "sheet_formula_steps", "sheet_checks", "sheet_special", "sheet_region", "sheet_check_formula", "dashboards", "dashboard", "validations", "preview_transform", "inspect_formula",
  "export_notes", "drill", "sheet_column_texts", "sheet_range_values", "sheet_range_colors", "sort_lists", "sheet_numbers",
  "source_drafts", "record_places", "workbook_structure",
  // They work results out again, or stop that: nobody's change is lost without them.
  "recalculate", "cancel_recalculation",
  // The assistant: never kept, or a message would be answered twice.
  "assistant_state", "assistant_send", "assistant_stop", "assistant_clear", "assistant_sql",
  // Writes a file to download but changes no data: never kept and resent after a reconnect.
  "export_query",
]);
/** Backoff before retrying a read the server refused as "overloaded". */
const OVERLOAD_RETRIES = [200, 400, 800];
/** Changes kept across a dropped connection: how long, and how many. Not longer, because others go on
 *  with the workbook meanwhile. A typed value is checked against what its cell showed; a fill, a paste
 *  or a format is not, so one that comes late could replace their newer work. */
const MUTATION_KEEP_MS = 30_000;
/** After the workbook was closed for being idle. A full server makes room for it only once another one
 *  was not used for 30 seconds, and a start waits in line for up to 60: this covers both. It does less
 *  harm than after another loss: others go on with the workbook meanwhile only when this page cannot
 *  reach the server. */
const IDLE_KEEP_MS = 90_000;
/** On this computer the server comes back when its owner starts it again: wait longer for it. Hardly
 *  anybody else works in the workbook meanwhile, and it remembers a change by its id (for its last
 *  10,000 revisions), so a late second try still applies once. */
const LOCAL_KEEP_MS = 60 * 60_000;
const MUTATION_KEEP_MAX = 100;

/** A failed request; `code` says why when the server knows (see `ErrorCode`). */
export class RpcError extends Error {
  /** For a `conflict`: what the change addressed moved or is gone (refresh; nothing to overwrite). */
  moved = false;
  constructor(message: string, public code?: ErrorCode) {
    super(message);
  }
}

/** Random id that makes a retried change apply once. */
function mutationId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const b = crypto.getRandomValues(new Uint8Array(16));
  return [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
}

export type CallOptions = {
  /** Called with the request id each time the request is sent (for `cancel`). */
  onSent?: (id: number) => void;
  /** Progress of a long request, 0–100. */
  onProgress?: (percentage: number) => void;
  /** How long the server should keep working on it. */
  timeoutMs?: number;
  /** What the person did ("paste"), to name the change in the undo list. */
  label?: string;
  /** A question that a change waits for: kept and asked again after a reconnect, as the change would be. */
  keep?: boolean;
  /** When the person made the change, if it waited in the page since: its place among all changes of this
   *  page (`nextTurn`). Without it that is now. */
  made?: number;
  /** The server compares every cell with what the person saw. So the change goes on when one that was made
   *  before it is lost. Every other change is given up with that one (see `Rpc.behindLost`). */
  checked?: boolean;
  /** What the change is called when it is lost. Without it that comes from `op`. */
  name?: string;
  /** Asked when the server says that somebody else changed a cell, of a change that only guessed what its cells have:
   *  what to send in its place, once, as nobody did. Null when somebody may have, or why it is refused in other words. */
  mend?: () => Promise<object | string | null>;
};

type Pending = {
  /** The request without its id: resent as is (same mutation id) after a reconnect. */
  frame: Record<string, unknown>;
  mutation: boolean;
  attempt: number;
  opts: CallOptions;
  made: number;
  resolve: (v: any) => void;
  reject: (e: Error) => void;
  /** When it was kept for resending first, and how long it is. Two clocks tell the time: the computer's can
   *  be set back, and the page's own can stand still while the computer sleeps. */
  keptAt?: { clock: number; page: number };
  keepMs?: number;
};

/** Whether it waits for the connection to come back: a change does, and what a change waits for. */
const waits = (p: Pending): boolean => p.mutation || !!p.opts.keep;

/** What a lost change is called: “77” in A1, insert rows, delete sheet. */
const nameOf = (p: Pending): string => p.opts.name ?? String(p.frame.op).replace(/^sheet_(set|move)$/, "$1_cells")
  .replace(/^(.+)_(create|delete|rename|reorder|hide|unhide|duplicate|color|set|add|save|refresh|resolve)$/, "$2_$1")
  .replace(/^(sheet|table|step)_/, "").replaceAll("_", " ");
/** The names of lost changes in one line: of many the latest ones, as each was named when it was lost. */
const listed = (names: string[]): string => [...(names.length > 20 ? [`${names.length - 20} earlier ones`] : []), ...names.slice(-20)].join(", ");

/**
 * Whether this page's changes are saved: "saved" when every change it sent was acknowledged
 * (the server acknowledges after commit, docs/PROTOCOL.md), "saving" while some are in flight,
 * "unsaved" while some wait for the connection, "failed" when one was dropped unsaved (until
 * one that was made after that is acknowledged).
 */
type SaveState = "saved" | "saving" | "unsaved" | "failed";

/** JSON-RPC-ish client over one WebSocket per workbook, with automatic reconnect. */
export class Rpc {
  private ws: WebSocket | null = null;
  private pending = new Map<number, Pending>();
  /** Changes, and questions they wait for, until the connection is back (see `waits`). */
  private kept: Pending[] = [];
  /** Requests made while the socket was connecting, sent when it opens. */
  private connecting: Pending[] = [];
  /** View ids of the old connection, mapped to their reopened replacements. */
  private viewAlias = new Map<number, number>();
  private timers = new Set<number>();
  /** How long a change is kept that has to wait from now on. */
  private keepMs = MUTATION_KEEP_MS;
  private keptTimer = 0;
  private nextId = 1;
  private closed = false;
  private opened = false;
  private retry = 0;
  private retryTimer = 0;
  /** Not reconnecting until `reconnectNow`, or until a change waits to be sent (the workbook was
   *  paused while idle). */
  private paused = false;
  session = 0;
  /** The revision of the latest change this page made: the number of its step to undo. */
  made = 0;
  /** What the person did, for an Undo that is pressed before its change is answered. */
  readonly acts = new Acts();
  /** The revision of the change answered last, and those of the latest changes of this page. */
  savedAt = 0;
  readonly ours = new Set<number>();
  /** Revisions announced so far; a skip makes the client refresh (see `RevisionTracker`). */
  readonly revisions = new RevisionTracker();
  /** How many changes of this page were refused or lost, and why the last one was. */
  refused = { count: 0, why: "" };
  /** How often the connection was lost. */
  drops = 0;
  /** The revision the workbook was at when this connection began. */
  greeting = 0;
  private greeted = false;
  onEvent: (e: ServerEvent) => void = () => {};
  onStatus: (s: "connecting" | "open" | "closed") => void = () => {};
  /** Called when `saveState` changes. */
  onSaveState: (s: SaveState) => void = () => {};
  /** The state that was told last, and how many changes were lost then. */
  private lastSave = "saved 0";
  /** The changes that were lost: when each was made, and when it was given up (see `nextTurn`). */
  private losses: { made: number; at: number }[] = [];
  /** What was lost and not followed by a saved change yet, by name. */
  private gone: string[] = [];

  /** See `SaveState`. */
  get saveState(): SaveState {
    const unacked = this.drafts + [...this.pending.values()].filter((p) => p.mutation).length
      + this.kept.length + this.connecting.filter((p) => p.mutation).length;
    if (unacked) return this.ws?.readyState === WebSocket.OPEN && !(this.held && this.kept.length) ? "saving" : "unsaved";
    return this.gone.length ? "failed" : "saved";
  }

  /** What was lost, in words, until a change is saved that was made after that; empty when nothing was. */
  get lost(): string {
    const n = this.gone.length;
    return n && `${n === 1 ? "A change was" : `${n} changes were`} lost while the connection was down: ${listed(this.gone)}. Check the last edits and make them again.` || "";
  }

  /** Whether a change made at `turn` waited behind one that was lost since. It was made on top of something
   *  that is not there. */
  behindLost(turn: number): boolean { return this.losses.some((l) => l.made < turn && turn < l.at); }

  private drafts = 0;
  /** A change is on its way to being sent (its formula is checked first): not saved until the
   *  returned function was called and what was sent by then is. */
  hold(): () => void {
    this.drafts++;
    this.notifySave();
    let held = true;
    return () => { if (held) { held = false; this.drafts--; this.notifySave(); } };
  }

  private notifySave(): void {
    if (this.closed) return;
    const s = this.saveState, now = `${s} ${this.gone.length}`;
    if (now !== this.lastSave) { this.lastSave = now; this.onSaveState(s); }
  }

  /** Changes are given up without being saved (the connection did not come back in time), and with them the
   *  ones behind them that the server would not check: a fill would copy a cell that did not get its value,
   *  over what somebody else entered meanwhile. One message names all, as the page shows one at a time. */
  private lose(over: Pending[], why?: string): void {
    const all: Pending[] = [], at = nextTurn(), take = (p: Pending) => { all.push(p); this.losses.push({ made: p.made, at }); };
    over.forEach(take);
    // Each takes along what was made after it: they are in that order.
    for (const p of this.kept) if (!all.includes(p) && this.goesToo(p)) take(p);
    if (!all.length) return;
    this.kept = this.kept.filter((p) => !all.includes(p));
    this.gone.push(...all.map(nameOf));
    const n = this.gone.length, message = why ?? `connection lost: ${n === 1 ? "the change" : `${n} changes`} could not be saved (${listed(this.gone)})`;
    this.refused = { count: this.refused.count + all.length, why: message };
    for (const p of all) p.reject(new RpcError(message, "unavailable"));
    this.notifySave();
  }
  private goesToo(p: Pending): boolean { return p.mutation && !p.opts.checked && this.behindLost(p.made); }
  /** Called after a reconnect so views can be reopened; kept changes are resent once it settles. */
  onReconnect: () => void | Promise<void> = () => {};
  /** Called when a (re)connect attempt fails before the socket opened. */
  onConnectFailed: () => void = () => {};

  /** Asked after a reconnect: whether this window may still make changes. While it may not, kept
   *  changes wait (a server that restarted refuses them until the person opens it again). */
  mayChange: () => Promise<boolean> = async () => true;
  /** Kept changes wait for the person to open the server again. */
  private held = false;

  constructor(private workbookId: string) {}

  connect(): Promise<void> {
    return new Promise((resolve, reject) => {
      const proto = location.protocol === "https:" ? "wss" : "ws";
      const url = `${proto}://${location.host}/ws/${seg(this.workbookId)}`;
      const local = localSecret();
      const ws = local ? new WebSocket(url, [`alephgrid-local.${local}`]) : new WebSocket(url);
      let opened = false;
      ws.onopen = async () => {
        if (this.closed) return;
        opened = true;
        const reconnecting = this.opened;
        this.opened = true;
        this.retry = 0;
        this.onStatus("open");
        for (const p of this.connecting.splice(0)) this.send(p);
        this.notifySave();
        resolve();
        if (!reconnecting) return;
        try { this.held = !await this.mayChange(); } catch { /* asked again at the next reconnect */ }
        try { await this.onReconnect(); } catch { /* the screen reports its own errors */ }
        if (this.ws === ws && !this.held) this.resendKept();
      };
      ws.onmessage = (m) => !this.closed && this.receive(m.data);
      ws.onclose = () => {
        if (this.closed || this.ws !== ws) return;
        this.ws = null;
        this.drops++;
        for (const p of this.connecting.splice(0)) p.reject(new RpcError("not connected", "unavailable"));
        this.dropped();
        // A change waits: come back for it, also to a workbook that was closed for being idle.
        if (this.kept.length) this.paused = false;
        this.onStatus("closed");
        this.notifySave();
        if (!opened) {
          if (!this.opened && this.retry === 0) reject(new Error("could not connect to workbook"));
          this.onConnectFailed();
        }
        if (!this.closed && !this.paused) {
          const delay = Math.min(3_000, 500 * 2 ** this.retry++);
          this.retryTimer = window.setTimeout(() => !this.closed && this.connect().catch(() => {}), delay);
        }
      };
      this.ws = ws;
      // Said last: what the screen asks for on hearing it is sent when the socket opens.
      this.onStatus("connecting");
    });
  }

  /** Try to reconnect now instead of waiting for the next retry (ends a pause). */
  reconnectNow(): void {
    this.paused = false;
    if (this.closed || this.ws) return;
    clearTimeout(this.retryTimer);
    this.connect().catch(() => {});
  }

  /** Connect again with the session this browser holds now. */
  renew(): void {
    const ws = this.ws;
    if (!ws) { this.reconnectNow(); return; }
    this.retry = 0;
    ws.close();
  }

  /** Stop reconnecting by itself: the server closed an idle workbook. It lasts until `reconnectNow`,
   *  and ends by itself when a change waits as the connection ends, or comes later. */
  pause(): void {
    this.paused = true;
    clearTimeout(this.retryTimer);
    this.keepMs = IDLE_KEEP_MS;
    // The server can refuse a change just before it says why.
    for (const p of this.kept) p.keepMs = Math.max(p.keepMs!, IDLE_KEEP_MS);
  }

  get isPaused(): boolean {
    return this.paused;
  }

  /**
   * Close for good: no reconnects, no more events, and replies still in flight are
   * dropped (their promises never settle, so no callback runs after the screen is gone).
   */
  close(): void {
    this.closed = true;
    clearTimeout(this.retryTimer);
    clearTimeout(this.keptTimer);
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
    this.pending.clear();
    this.kept = [];
    this.connecting = [];
    this.onEvent = () => {};
    this.onStatus = () => {};
    this.onSaveState = () => {};
    this.onReconnect = () => {};
    this.onConnectFailed = () => {};
    const ws = this.ws;
    this.ws = null;
    ws?.close();
  }

  get isClosed(): boolean {
    return this.closed;
  }

  /** After a reconnect: a change sent for view `from` goes to the reopened view `to`. */
  aliasView(from: number, to: number): void {
    if (from !== to) this.viewAlias.set(from, to);
  }

  /** Asked before a change goes: null to send it at once. Else it waits for this, which fails when what the change is
   *  for is not in its place any more (see aim.ts). */
  before: (params: object) => Promise<void> | null = () => null;
  /** A change was refused because its cells or rows are others now, and the person was told. */
  outdated = false;

  /** Send one operation; request and result types come from the generated protocol. */
  call<O extends OpName>(op: O, ...params: {} extends Sent<O> ? [Sent<O>?] : [Sent<O>]): Promise<Results[O]> {
    return this.request(op, (params[0] ?? {}) as Sent<O>, {});
  }

  /** `call` with options: the request id (to cancel it), progress, a server-side timeout. */
  request<O extends OpName>(op: O, params: Sent<O>, opts: CallOptions): Promise<Results[O]> {
    const ask = READS.has(op) ? null : this.before(params);
    if (!ask) return this.submit(op, params, opts);
    // It was made now, and is not saved until it is sent and answered.
    const made = opts.made ?? nextTurn(), answered = this.hold();
    return ask.catch((e: RpcError) => { this.turnedDown(e); throw e; }).then(() => this.submit(op, params, { ...opts, made })).finally(answered);
  }
  private turnedDown(e: RpcError): void {
    this.refused = { count: this.refused.count + 1, why: e.message };
    if (e.code === "conflict") this.outdated = true;
  }

  private submit<O extends OpName>(op: O, params: object, opts: CallOptions): Promise<Results[O]> {
    const mutation = !READS.has(op);
    const frame: Record<string, unknown> = { op, ...params };
    if (mutation) frame.mutation_id = mutationId();
    if (opts.timeoutMs) frame.timeout_ms = opts.timeoutMs;
    if (opts.label) frame.step_label = opts.label;
    return new Promise<Results[O]>((resolve, reject) => {
      this.go({ frame, mutation, attempt: 0, opts, made: opts.made ?? nextTurn(), resolve, reject });
      this.notifySave();
    });
  }
  private go(p: Pending): void {
    if (this.goesToo(p)) this.lose([p]);
    else if (this.ws?.readyState === WebSocket.OPEN) this.send(p);
    else if (waits(p) && this.opened && !this.closed) {
      this.keep(p);
      // Nobody tries to connect to a paused workbook, and now there is a reason to.
      if (this.paused) this.reconnectNow();
    }
    // Still connecting (a just-loaded page, or a reconnect in progress): send it once the
    // socket opens, or fail if this attempt fails.
    else if (this.ws?.readyState === WebSocket.CONNECTING && !this.closed) this.connecting.push(p);
    else p.reject(new RpcError("not connected", "unavailable"));
  }

  /** Ask the server to stop request `id` (it then fails with code "cancelled"). */
  cancel(id: number): Promise<boolean> {
    return this.call("cancel", { request: id });
  }

  private send(p: Pending): void {
    const id = this.nextId++;
    const frame: Record<string, unknown> = { ...p.frame, id };
    if (p.mutation && typeof frame.view_id === "number") {
      // Follow reopen after reopen (bounded, in case of a cycle).
      for (let i = 0; i < 16 && this.viewAlias.has(frame.view_id as number); i++) frame.view_id = this.viewAlias.get(frame.view_id as number);
    }
    this.pending.set(id, p);
    this.ws!.send(JSON.stringify(frame));
    p.opts.onSent?.(id);
  }

  /** Keep a change for resending once the connection is back (bounded in time and count). */
  private keep(p: Pending): void {
    p.keptAt ??= { clock: Date.now(), page: performance.now() };
    p.keepMs = Math.max(p.keepMs ?? 0, localSecret() ? LOCAL_KEEP_MS : this.keepMs);
    // In the order in which they were made: an older one without an answer comes only when the connection ends.
    this.kept.push(p);
    this.kept.sort((a, b) => a.made - b.made);
    // The newest one: the others would be given up with an older one.
    if (this.kept.length > MUTATION_KEEP_MAX) this.lose([this.kept.pop()!], "connection lost: too many unsaved changes");
    this.giveUp();
  }

  /** Give up what was kept for too long, and look again when the time of the next one is over. The
   *  clocks decide, whichever says so first, and not the timer: that one stands still while the computer
   *  sleeps. */
  private giveUp(): void {
    clearTimeout(this.keptTimer);
    const clock = Date.now(), page = performance.now();
    const left = (p: Pending) => Math.ceil(p.keepMs! - Math.max(clock - p.keptAt!.clock, page - p.keptAt!.page));
    this.lose(this.kept.filter((p) => left(p) <= 0));
    if (this.kept.length) this.keptTimer = window.setTimeout(() => this.giveUp(), Math.min(...this.kept.map(left)));
  }

  /** The socket closed: keep unacknowledged changes, fail reads. */
  private dropped(): void {
    const pending = [...this.pending.values()];
    this.pending.clear();
    for (const p of pending) {
      if (waits(p)) this.keep(p);
      else p.reject(new RpcError("connection lost", "unavailable"));
    }
  }

  private resendKept(): void {
    this.giveUp();
    const kept = this.kept;
    this.kept = [];
    for (const p of kept) {
      if (this.ws?.readyState === WebSocket.OPEN) this.send(p);
      else this.keep(p);
    }
    this.keepMs = MUTATION_KEEP_MS;
    this.notifySave();
  }

  private receive(data: string): void {
    const msg = JSON.parse(data);
    if (msg.event) {
      if (msg.event === "hello") {
        this.session = msg.session;
        // A reconnect refreshes everything anyway (`onReconnect`); the first hello starts the count.
        this.revisions.hello(msg.revision);
        this.greeting = msg.revision;
        this.greeted = true;
      }
      let gap = false;
      if (msg.event === "resync") this.revisions.caughtUp(msg.revision ?? this.revisions.last);
      else if (typeof msg.revision === "number" && msg.event !== "hello" && this.greeted) gap = this.revisions.see(msg.revision);
      // The server closes the connection next; reconnecting would be refused.
      if (msg.event === "access_revoked") {
        this.closed = true;
        clearTimeout(this.retryTimer);
      }
      if (msg.event === "progress") {
        for (const [id, p] of this.pending) if (id === msg.request) p.opts.onProgress?.(msg.percentage);
      }
      this.onEvent(msg as ServerEvent);
      // A revision was never announced: refresh what is shown, as after dropped events.
      if (gap) this.onEvent({ event: "resync", revision: msg.revision } as ServerEvent);
      return;
    }
    const p = this.pending.get(msg.id);
    if (!p) return;
    this.pending.delete(msg.id);
    if (msg.ok) {
      if (p.mutation) {
        // One that was made before the loss says nothing about that.
        if (p.made > (this.losses.at(-1)?.at ?? 0)) this.gone = [];
        if (typeof msg.revision === "number") {
          this.made = Math.max(this.made, msg.revision);
          this.savedAt = msg.revision;
          if (p.frame.op !== "step_undo" && p.frame.op !== "step_redo") this.acts.note("saved", p.made);
          this.ours.add(msg.revision);
          if (this.ours.size > 2000) for (const old of this.ours) { this.ours.delete(old); break; }
        }
      }
      p.resolve(msg.result);
      this.notifySave();
      return;
    }
    try { this.settleFailure(p, msg); } finally { this.notifySave(); }
  }

  /** A request failed: retry a busy read, keep a change the server could not run yet, or reject. */
  private settleFailure(p: Pending, msg: { error: string; code?: ErrorCode; moved?: boolean }): void {
    // A busy server: try a read again shortly.
    if (msg.code === "overloaded" && !p.mutation && p.attempt < OVERLOAD_RETRIES.length) {
      const t = window.setTimeout(() => {
        this.timers.delete(t);
        if (this.ws?.readyState === WebSocket.OPEN) this.send(p);
        else p.reject(new RpcError("connection lost", "unavailable"));
      }, OVERLOAD_RETRIES[p.attempt++]);
      this.timers.add(t);
      return;
    }
    // The workbook is closing or restarting: a change may not have run, so send it again
    // after the reconnect (its mutation id keeps it from applying twice).
    if (msg.code === "unavailable" && waits(p) && this.opened && !this.closed) {
      this.keep(p);
      return;
    }
    // The sheet is named by its place, where another one can stand by now (a copy put before it).
    const err = new RpcError(msg.error.replace(/^(rows, columns or cells of )sheet ".*"( were inserted, deleted or moved)/, "$1the sheet$2"), msg.code);
    err.moved = !!msg.moved;
    if (p.opts.mend && err.code === "conflict" && !err.moved) void this.mend(p, err);
    else this.fail(p, err);
  }
  private fail(p: Pending, err: RpcError): void {
    if (p.mutation) this.turnedDown(err);
    p.reject(err);
  }
  /** See `CallOptions.mend`. The change is neither saved nor refused until this is known. */
  private async mend(p: Pending, err: RpcError): Promise<void> {
    const { mend, ...opts } = p.opts, known = this.hold();
    try {
      const now = await mend!();
      // Without an answer for want of a connection it is sent again as it was, and asked again.
      if (now && typeof now === "object") Object.assign(p, { opts, frame: { ...p.frame, ...now, mutation_id: mutationId() } });
      if (now === null || typeof now === "string") this.fail(p, now ? new RpcError(now, err.code) : err);
      else this.go(p);
    } catch (e) {
      if ((e as RpcError).code === "unavailable") this.go(p); else this.fail(p, err);
    } finally { known(); }
  }
}
