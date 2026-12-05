// U.10: server administration for instance admins: what the server is (version, sign-in,
// SQL), its resources and the open workbooks, live sessions, backups, usage and limits per
// space, and the audit log. Standalone use stays simple: one dialog, opened from the hub.

import { http } from "./api";
import { bytes } from "./format";
import type { AuditEvent, ResourceUsage, SpaceUsage } from "./protocol";
import { confirmDialog, el, formDialog, openModal, toast, toastError } from "./ui";

type Backup = { name: string; created_at_ms: number; workbooks: number; bytes: number };
type Session = { session: number; workbook: string; outbox_bytes: number; peak_outbox_bytes: number };

function table(caption: string, head: string[], rows: (string | Node)[][]): HTMLElement {
  if (!rows.length) return el("p", { class: "muted" }, "Nothing here yet.");
  return el("table", { class: "result-table admin-table" },
    el("caption", { class: "sr-only" }, caption),
    el("thead", {}, el("tr", {}, ...head.map((h) => el("th", { scope: "col" }, h)))),
    el("tbody", {}, ...rows.map((r) => el("tr", {}, ...r.map((c) => el("td", {}, c))))));
}

const SECTIONS = ["Overview", "Workbooks and memory", "Sessions", "Backups", "Usage and limits", "Audit log", "Single sign-on", "Realms"] as const;

interface SsoState { configured: boolean; source?: string; issuer?: string; client_id?: string; client_secret?: boolean; scopes?: string; groups_claim?: string; label?: string; join?: string; redirect_uri?: string | null }

interface RealmRow { id: string; slug: string; name: string | null; created_at: number; disabled_at: number | null; issuer: string; open: boolean; needs_setup: boolean }
type Section = (typeof SECTIONS)[number];

async function render(section: Section, body: HTMLElement): Promise<void> {
  body.replaceChildren(el("p", { class: "muted" }, "Loading…"));
  switch (section) {
    case "Overview": {
      const c = await http<Record<string, unknown>>("GET", "/api/config");
      const r = await http<ResourceUsage>("GET", "/api/admin/resources");
      body.replaceChildren(el("dl", { class: "admin-facts" },
        el("dt", {}, "Version"), el("dd", {}, String(c.version)),
        el("dt", {}, "Sign-in"), el("dd", {}, c.auth === "local" ? "Local (no sign-in; this machine only)" : "Accounts (password or single sign-on)"),
        el("dt", {}, "SQL"), el("dd", {}, c.allow_sql ? "Allowed for people who may query" : "Disabled on this server"),
        el("dt", {}, "Memory budget"), el("dd", {}, bytes(r.budget.memory_bytes)),
        el("dt", {}, "Threads"), el("dd", {}, String(r.budget.threads)),
        el("dt", {}, "Temporary disk"), el("dd", {}, bytes(r.budget.temp_disk_bytes)),
        el("dt", {}, "Workbook size limit"), el("dd", {}, r.workbook_size_limit ? bytes(r.workbook_size_limit) : "none"),
        el("dt", {}, "Free disk"), el("dd", {}, r.disk_free_bytes == null ? "unknown" : bytes(r.disk_free_bytes)),
        el("dt", {}, "Disk reserve"), el("dd", { class: r.disk_reserve_bytes && !r.disk_reserve_held ? "admin-warning" : "" },
          !r.disk_reserve_bytes ? "off"
            : r.disk_reserve_held ? `${bytes(r.disk_reserve_bytes)} kept for a full disk`
            : `released: the disk filled up. Free space; the ${bytes(r.disk_reserve_bytes)} reserve comes back by itself`),
        el("dt", {}, "Open workbooks"), el("dd", {}, String(r.allocations.length))));
      break;
    }
    case "Single sign-on": {
      // An identity provider saved here (EA.14.2), for this server or this realm.
      const draw = async (): Promise<void> => {
        const c = await http<SsoState>("GET", "/api/admin/sso");
        const facts = c.configured
          ? el("dl", { class: "admin-facts" },
            el("dt", {}, "Issuer"), el("dd", { class: "mono" }, c.issuer ?? ""),
            el("dt", {}, "Client id"), el("dd", { class: "mono" }, c.client_id ?? ""),
            el("dt", {}, "Client secret"), el("dd", {}, c.client_secret ? "saved (sealed)" : "none (public client)"),
            el("dt", {}, "Who may join"), el("dd", {}, c.join === "any" ? "anyone the provider signs in" : "people with an invitation"),
            el("dt", {}, "Set by"), el("dd", {}, c.source ?? ""))
          : el("p", { class: "muted" }, "Not set up: people sign in with a password or a passkey.");
        const edit = el("button", { class: "btn btn-primary", type: "button" }, c.configured ? "Change…" : "Set up…");
        edit.addEventListener("click", async () => {
          const ok = await formDialog("Single sign-on (OpenID Connect)", [
            { name: "issuer", label: "Issuer", value: c.issuer ?? "", hint: "https://login.example.com/… (its /.well-known/openid-configuration is read)" },
            { name: "client_id", label: "Client id", value: c.client_id ?? "" },
            { name: "client_secret", label: "Client secret", type: "password", hint: c.client_secret ? "leave empty to keep the saved one" : "empty for a public client" },
            { name: "label", label: "Button text", value: c.label ?? "Sign in with SSO" },
            { name: "join", label: "Who may join (invite or any)", value: c.join ?? "invite" },
            { name: "groups_claim", label: "Groups claim", value: c.groups_claim ?? "groups" },
          ], "Save", async (v) => {
            try {
              const body: Record<string, string> = { issuer: v.issuer.trim(), client_id: v.client_id.trim(), label: v.label.trim(), join: v.join.trim(), groups_claim: v.groups_claim.trim() };
              if (v.client_secret.trim() || !c.client_secret) body.client_secret = v.client_secret.trim();
              await http("PUT", "/api/admin/sso", body);
              return null;
            } catch (e) { return (e as Error).message; }
          });
          if (ok) { toast("Single sign-on saved", "success"); await draw(); }
        });
        const remove = el("button", { class: "btn", type: "button", hidden: !c.configured || c.source !== "saved" }, "Remove");
        remove.addEventListener("click", async () => {
          if (!(await confirmDialog("Remove single sign-on?", "People who signed in through it sign in with a password or passkey afterwards, if they have one.", "Remove"))) return;
          try { await http("DELETE", "/api/admin/sso"); await draw(); } catch (e) { toastError(e); }
        });
        body.replaceChildren(
          el("p", { class: "dialog-lede" }, `Register this callback address with the identity provider: ${c.redirect_uri ?? "(set --public-url first)"}`),
          facts, el("div", { class: "dialog-actions" }, ...(c.source === "command line" ? [] : [edit, remove])));
      };
      await draw();
      break;
    }
    case "Realms": {
      // More than one usable realm (EA.8): unrelated tenants on this server, each with its own
      // people, sign-in, agents, receipts and workbooks under /realms/<slug>.
      const c = await http<{ realms?: boolean }>("GET", "/api/config");
      if (!c.realms) {
        body.replaceChildren(el("p", { class: "dialog-lede" }, "This server hosts one realm. Several realms (unrelated tenants under /realms/<name>) come with the realms module."));
        break;
      }
      const draw = async (): Promise<void> => {
        const rows = await http<RealmRow[]>("GET", "/api/admin/realms");
        const out = el("pre", { class: "mono", hidden: true });
        const add = el("button", { class: "btn btn-primary", type: "button" }, "New realm…");
        add.addEventListener("click", async () => {
          let made: { setup_url: string; setup_code: string | null } | null = null;
          await formDialog("New realm", [
            { name: "slug", label: "Short name", hint: "a-z, 0-9 and hyphens; its address is /realms/<short name>" },
            { name: "name", label: "Display name" },
          ], "Create", async (v) => {
            try {
              made = await http<{ setup_url: string; setup_code: string | null }>("POST", "/api/admin/realms", { slug: v.slug.trim(), name: v.name.trim() || v.slug.trim() });
              return null;
            } catch (e) { return (e as Error).message; }
          });
          if (!made) return;
          const m: { setup_url: string; setup_code: string | null } = made;
          toast("Realm created", "success");
          await draw();
          out.hidden = false;
          out.textContent = `Give the realm's first admin this address and code (shown once):\n${m.setup_url}\nSetup code: ${m.setup_code ?? "(already set up)"}`;
          body.append(out);
        });
        const lines = rows.map((r) => {
          const toggle = el("button", { class: "btn btn-small", type: "button" }, r.disabled_at ? "Enable" : "Disable");
          toggle.addEventListener("click", async () => {
            if (!r.disabled_at && !(await confirmDialog(`Disable ${r.slug}?`, "Nobody can reach the realm until it is enabled again. Its data stays.", "Disable"))) return;
            try { await http("POST", `/api/admin/realms/${encodeURIComponent(r.slug)}/state`, { enabled: !!r.disabled_at }); await draw(); } catch (e) { toastError(e); }
          });
          const state = r.disabled_at ? "disabled" : r.needs_setup ? "waiting for its first admin" : r.open ? "open" : "not open (see the server log)";
          return [r.name ?? r.slug, r.issuer, state, toggle] as (string | Node)[];
        });
        const move = el("button", { class: "btn", type: "button", hidden: rows.length === 0 }, "Move an organization…");
        move.addEventListener("click", async () => {
          const names = ["default", ...rows.filter((r) => !r.disabled_at).map((r) => r.slug)].join(", ");
          let done: Record<string, unknown> | null = null;
          await formDialog("Move an organization to another realm", [
            { name: "org", label: "Organization id", hint: "shown in the organization's settings" },
            { name: "from", label: "From realm", value: "default", hint: names },
            { name: "to", label: "To realm", hint: names },
          ], "Move", async (v) => {
            try {
              done = await http<Record<string, unknown>>("POST", "/api/admin/realms/move-org", { org: v.org.trim(), from: v.from.trim(), to: v.to.trim() });
              return null;
            } catch (e) { return (e as Error).message; }
          });
          if (done) toast("The organization moved. Its members sign in again in the new realm.", "success");
        });
        body.replaceChildren(
          el("p", { class: "dialog-lede" }, "Each realm has its own people, sign-in, agent grants, receipts and workbooks; nothing is shared between realms. Its own admins run it once it is set up. Moving an organization ends its sessions, agent grants, service tokens and invitations in the realm it leaves."),
          table("Realms", ["Name", "Address", "State", ""], lines),
          el("div", { class: "dialog-actions" }, add, move));
      };
      await draw();
      break;
    }
    case "Workbooks and memory": {
      const r = await http<ResourceUsage>("GET", "/api/admin/resources");
      body.replaceChildren(
        el("p", { class: "dialog-lede" }, `Uploads in progress use ${bytes(r.upload_bytes)} of ${bytes(r.upload_budget)}. A workbook nobody has open sleeps and holds no memory; that is normal.`),
        table("Open workbooks", ["Workbook", "Memory", "Threads", "Jobs", "Database"], r.allocations.map((a) => [a.workbook, a.duckdb_memory_limit, a.duckdb_threads, String(a.jobs), bytes(a.database_bytes)])));
      break;
    }
    case "Sessions": {
      const s = await http<Session[]>("GET", "/api/admin/sessions");
      body.replaceChildren(table("Live sessions", ["Session", "Workbook", "Queued to send", "Peak"], s.map((x) => [String(x.session), x.workbook, bytes(x.outbox_bytes), bytes(x.peak_outbox_bytes)])));
      break;
    }
    case "Backups": {
      const list = await http<Backup[]>("GET", "/api/admin/backups");
      const make = el("button", { class: "btn btn-primary", type: "button" }, "Back up now");
      make.addEventListener("click", async () => {
        make.disabled = true;
        try { await http("POST", "/api/admin/backups"); toast("Backup made", "success"); await render(section, body); }
        catch (e) { toastError(e, body); make.disabled = false; }
      });
      const rows = list.map((b) => {
        const del = el("button", { class: "btn btn-small", type: "button", "aria-label": `Delete backup ${b.name}` }, "Delete");
        del.addEventListener("click", async () => {
          if (!(await confirmDialog(`Delete backup ${b.name}?`, "The copy is removed from the server's disk.", "Delete",
            () => http("DELETE", `/api/admin/backups/${encodeURIComponent(b.name)}`)))) return;
          await render(section, body);
        });
        return [new Date(b.created_at_ms).toLocaleString(), String(b.workbooks), bytes(b.bytes), del];
      });
      body.replaceChildren(
        el("p", { class: "dialog-lede" }, "Backups are consistent copies of every workbook and the server's settings, kept on this server's disk under .backups (the newest few). Restore with alephgrid --restore-from while the server is stopped; copy them elsewhere for safety."),
        el("div", { class: "dialog-actions admin-actions" }, make),
        table("Backups", ["Made", "Workbooks", "Size", ""], rows));
      break;
    }
    case "Usage and limits": {
      const u = (await http<{ spaces: SpaceUsage[] }>("GET", "/api/admin/usage")).spaces;
      body.replaceChildren(table("Usage per space", ["Space", "Workbooks", "Open", "Storage", "Jobs", "Limits"], u.map((x) => {
        const l = x.limits;
        const parts = [
          l.storage_bytes !== undefined ? `storage ${bytes(l.storage_bytes)}` : "",
          l.workbooks !== undefined ? `${l.workbooks} workbooks` : "",
          l.open_workbooks !== undefined ? `${l.open_workbooks} open` : "",
          l.jobs !== undefined ? `${l.jobs} jobs` : "",
          l.compute_memory_bytes !== undefined ? `memory ${bytes(l.compute_memory_bytes)}` : "",
        ].filter(Boolean);
        return [x.space.name, String(x.workbooks), String(x.open_workbooks), bytes(x.storage_bytes), String(x.jobs), parts.join(", ") || "none"];
      })));
      break;
    }
    case "Audit log": {
      const events = await http<AuditEvent[]>("GET", "/api/admin/audit?limit=200");
      body.replaceChildren(table("Audit log", ["When", "Who", "What", "Where"], events.map((e) => [new Date(e.at).toLocaleString(), e.actor, e.action, e.workbook ?? e.space_id ?? ""])));
      break;
    }
  }
}

/** The administration dialog (instance admins; the local user is one). */
export function adminDialog(): void {
  const body = el("div", { class: "admin-body", role: "tabpanel", tabindex: "0", "data-errors": true });
  const tabs = SECTIONS.map((s, i) => el("button", { class: "admin-tab", role: "tab", type: "button", id: `admin-tab-${i}`, "aria-selected": i === 0 ? "true" : "false", tabindex: i === 0 ? "0" : "-1" }, s));
  const list = el("div", { class: "admin-tabs", role: "tablist", "aria-label": "Administration sections" }, ...tabs);
  const pick = (i: number) => {
    tabs.forEach((t, j) => { t.setAttribute("aria-selected", j === i ? "true" : "false"); t.tabIndex = j === i ? 0 : -1; });
    body.setAttribute("aria-labelledby", tabs[i].id);
    render(SECTIONS[i], body).catch((e) => body.replaceChildren(el("p", { role: "alert", class: "dialog-error" }, (e as Error).message)));
  };
  tabs.forEach((t, i) => {
    t.addEventListener("click", () => pick(i));
    t.addEventListener("keydown", (e) => {
      const d = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
      if (!d) return;
      e.preventDefault();
      const n = (i + d + tabs.length) % tabs.length;
      tabs[n].focus();
      pick(n);
    });
  });
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide admin-dialog" }, el("h2", {}, "Server administration"), list, body, el("div", { class: "dialog-actions" }, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  pick(0);
  tabs[0].focus();
}
