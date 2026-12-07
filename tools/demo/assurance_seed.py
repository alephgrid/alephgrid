#!/usr/bin/env python3
"""Seed a running Alephgrid server (--auth accounts) with a governed accounts payable demo.

Called by assurance_seed.sh, which starts the server. Uses only the server's HTTP,
WebSocket and MCP API. See README.md in this directory for what it makes.
"""

import argparse
import json
import random
import sys
import time

import apdata
from client import ApiError, Http, Mcp, Ws, accept_invite, login

PASSWORD = "ap-demo-2026!"
PEOPLE = {
    # key: (name, email, space role, what they do)
    "dana": ("Dana Whitfield", "dana.whitfield@ap-demo.test", "owner", "Controller: approves agent changes, owns the rules"),
    "sam": ("Sam Okafor", "sam.okafor@ap-demo.test", "owner", "AP lead: the agent acts for Sam, so Sam cannot approve its changes"),
    "lena": ("Lena Brandt", "lena.brandt@ap-demo.test", "editor", "Assistant controller: second approver for new payments"),
    "rui": ("Rui Costa", "rui.costa@ap-demo.test", "auditor", "Internal audit: reads everything, exports evidence, changes nothing"),
}
SEED = 20261231
TRUSTED_DUE_FIXES = 12  # approved due-date fixes the agent needs before one is approved in advance


def log(msg):
    print("  " + msg, flush=True)


def sql_text(v):
    return "'" + str(v).replace("'", "''") + "'"


def p(name, value, kind="text"):
    return {"name": name, "type": kind, "value": str(value)}


class Seed:
    def __init__(self, host, port, admin_email, admin_password):
        self.host, self.port = host, port
        self.admin_email, self.admin_password = admin_email, admin_password
        self.rng = random.Random(SEED)
        self.stats = {"proposed": 0, "applied": 0, "approved_by_people": 0, "auto_approved": 0, "rejected": 0,
                      "reverted": 0, "stale": 0, "refused_at_proposal": 0, "two_person_approvals": 0,
                      "batch_approved": 0, "tainted": 0}
        self.notes = []  # things the API did not allow, or that behaved unexpectedly
        self.receipts = []  # (label, hash, seq, kind)
        self.decisions = {"dana": 0, "lena": 0}
        self.cs = []  # every changeset made: dict(task, id, state, ...)

    # ------------------------------------------------------------------ setup

    def setup_people(self):
        self.admin, me = login(self.host, self.port, self.admin_email, self.admin_password)
        self.org = me["orgs"][0]["org"]["id"]
        space = self.admin.post("/api/spaces", {"name": "Finance", "org": self.org})
        self.space = space["id"]
        log("space Finance: %s" % self.space)
        self.s = {}
        for key, (name, email, role, _) in PEOPLE.items():
            inv = self.admin.post("/api/orgs/%s/invites" % self.org,
                                  {"email": email, "org_role": "member", "space": self.space, "space_role": role, "days": 7})
            self.s[key], _ = accept_invite(self.host, self.port, inv["code"], name, PASSWORD)
            log("%s (%s) joined as %s" % (name, email, role))
        # Editors may decide (so the assistant controller is an approver); nobody approves
        # what an agent acting for them proposed.
        self.s["dana"].patch("/api/spaces/%s" % self.space, {"decide_role": "editor", "allow_self_approval": False})
        log("deciding role: editor; self-approval: off")

    def setup_workbook(self):
        inv, pay, self.work = apdata.make(SEED)
        self.inv, self.pay = inv, pay
        wb = self.s["sam"].post("/api/workbooks", {"name": "Accounts payable", "space": self.space})
        self.wb = wb["id"]
        log("workbook Accounts payable: %s" % self.wb)
        # Load over the WebSocket the web client uses, in small chunks. A chunk whose reply is
        # lost is not sent twice: after reconnecting, the row count says where to go on.
        for attempt in range(5):
            ws = None
            try:
                ws = Ws(self.s["sam"], self.wb, timeout=20)
                self._load(ws, inv, pay)
                return
            except OSError as e:
                log("loading stalled (%s); reconnecting" % (e or "timeout"))
                time.sleep(2)
            finally:
                if ws:
                    ws.close()
        raise RuntimeError("could not load the tables over the WebSocket")

    @staticmethod
    def _count(ws, table):
        try:
            res = ws.call("query", sql="SELECT count(*) AS n FROM %s" % table)
        except RuntimeError:
            return None  # no such table yet
        rows = res.get("rows") if isinstance(res, dict) else None
        if not rows:
            raise RuntimeError("unexpected query reply: %s" % str(res)[:200])
        first = rows[0]
        first = list(first.values())[0] if isinstance(first, dict) else first[0]
        return int(first)

    def _load(self, ws, inv, pay):
        create = {
            "invoices": ("SELECT * FROM (VALUES ('x'::VARCHAR, 'x'::VARCHAR, DATE '2026-10-01', 0.00::DECIMAL(12,2), "
                         "'USD'::VARCHAR, 'open'::VARCHAR, DATE '2026-10-01', '6000'::VARCHAR)) "
                         "v(invoice_no, vendor, invoice_date, amount, currency, status, due_date, gl_account) WHERE false"),
            "payments": ("SELECT * FROM (VALUES ('x'::VARCHAR, 'x'::VARCHAR, 'x'::VARCHAR, DATE '2026-10-01', "
                         "0.00::DECIMAL(12,2), 'USD'::VARCHAR, 'ACH'::VARCHAR)) "
                         "v(payment_id, invoice_no, vendor, paid_on, amount, currency, method) WHERE false"),
        }
        dates = {"invoice_date", "due_date", "paid_on"}

        def lit(col, v):
            if col in dates:
                return "DATE '%s'" % v
            if col == "amount":
                return "%.2f" % v
            return sql_text(v)

        for table, rows, cols in (("invoices", inv, apdata.INVOICE_COLUMNS), ("payments", pay, apdata.PAYMENT_COLUMNS)):
            have = self._count(ws, table)
            if have is None:
                ws.call("create_table_from_query", name=table, sql=create[table])
                have = 0
            for start in range(have, len(rows), 10):
                values = ",".join("(" + ",".join(lit(c, r[c]) for c in cols) + ")" for r in rows[start:start + 10])
                ws.call("sql_change", sql="INSERT INTO %s (%s) VALUES %s" % (table, ", ".join(cols), values))
            if have < len(rows):
                log("%s: %d rows loaded in chunks of 10" % (table, len(rows)))

    def setup_controls(self):
        checks = [
            ("Amounts are positive", "Every invoice and payment amount is above zero.",
             "SELECT count(*) = 0 AS ok, count(*) || ' amounts are zero or less' AS message FROM "
             "(SELECT amount FROM invoices WHERE amount <= 0 UNION ALL SELECT amount FROM payments WHERE amount <= 0)"),
            ("No invoice is paid more than its amount", "Payments of an invoice add up to its amount at most.",
             "SELECT count(*) = 0 AS ok, count(*) || ' invoices are paid more than their amount' AS message FROM "
             "(SELECT p.invoice_no FROM payments p JOIN invoices i ON i.invoice_no = p.invoice_no "
             "GROUP BY p.invoice_no, i.amount HAVING sum(p.amount) > i.amount)"),
            ("Every payment matches an invoice", "No payment names an invoice the table does not have.",
             "SELECT count(*) = 0 AS ok, count(*) || ' payments match no invoice' AS message FROM payments p "
             "WHERE NOT EXISTS (SELECT 1 FROM invoices i WHERE i.invoice_no = p.invoice_no)"),
            ("Paid invoices have a payment", "An invoice marked paid has at least one payment.",
             "SELECT count(*) = 0 AS ok, count(*) || ' paid invoices have no payment' AS message FROM invoices i "
             "WHERE i.status = 'paid' AND NOT EXISTS (SELECT 1 FROM payments p WHERE p.invoice_no = i.invoice_no)"),
        ]
        for name, desc, sql in checks:
            self.s["sam"].post("/api/workbooks/%s/checks" % self.wb, {"name": name, "sql": sql, "description": desc})
        ran = self.s["sam"].post("/api/workbooks/%s/checks/run" % self.wb, {})
        log("checks: %d added (%s)" % (len(checks), _check_summary(ran)))

        self.rules = [
            {"name": "Agents never delete rows", "match": {"kinds": ["delete"]}, "action": "block"},
            {"name": "Due-date corrections by a trusted agent", "match": {"tables": ["invoices"], "kinds": ["update"], "columns": ["due_date"]},
             "action": "auto_approve", "max_rows": 1, "trust": {"min_rate": 0.95, "min_outcomes": TRUSTED_DUE_FIXES}},
            {"name": "Two approvers for new payments", "match": {"tables": ["payments"], "kinds": ["insert"]},
             "action": "require", "approvals": 2, "role": "editor"},
        ]
        put = self.s["dana"].put("/api/spaces/%s/policy" % self.space, {"rules": self.rules})
        self._receipt("approval rules saved", put.get("receipt"))
        log("approval rules: %s" % "; ".join(r["name"] for r in self.rules))
        trust = self.s["dana"].put("/api/spaces/%s/trust" % self.space, {"guard": "flag"})
        log("overwrite guard: %s" % trust.get("guard", "flag"))
        lock = self.s["dana"].post("/api/workbooks/%s/locks" % self.wb,
                                   {"table": "invoices", "date_column": "invoice_date", "through": "2026-10-31",
                                    "note": "October 2026 is closed."})
        self.lock = lock
        self._receipt("period lock (October closed)", lock.get("receipt"))
        log("period lock: invoices dated through 2026-10-31 (%s rows)" % lock.get("rows"))

    def setup_agent(self):
        made = self.s["sam"].post("/api/agents", {"name": "AP assistant", "space": self.space, "workbooks": [self.wb],
                                                   "days": 30, "scopes": ["read", "propose"]})
        self.agent_id = made["connection"]["id"]
        self.mcp = Mcp(Http(self.host, self.port, bearer=made["secret"]))
        self.mcp.initialize()
        log("agent connection AP assistant: %s (acts for Sam Okafor)" % self.agent_id)

    # ------------------------------------------------------------------ the agent's work

    def plan(self):
        inv, w, rng = self.inv, self.work, self.rng
        pay_of = {}
        for row in self.pay:
            pay_of.setdefault(row["invoice_no"], row)
        tasks = []

        def add(kind, i, good=True, **extra):
            tasks.append(dict(kind=kind, i=i, key=inv[i]["invoice_no"], good=good, **extra))

        for i, right in w["gl"]:
            add("gl", i, gl=right)
        for i, right in w["vendor"]:
            add("vendor", i, vendor=right)
        due = list(w["due"])
        for i, right in due[:-1]:
            add("due", i, due=right)
        for i in w["settled_open"]:
            add("paid", i, payment=pay_of[inv[i]["invoice_no"]]["payment_id"])
        next_pay = 7001 + len(self.pay)
        for i, on, method in w["bank_feed"]:
            add("payment", i, payment="PAY-%05d" % next_pay, paid_on=on, method=method)
            next_pay += 1
        # Proposals a reviewer should turn down.
        clean = list(w["clean"])
        rng.shuffle(clean)
        for i in clean[:12]:
            right = apdata.vendor_gl(inv[i]["vendor"])
            wrong = rng.choice([g for g in sorted(apdata.GL_NAMES) if g != right])
            add("gl", i, good=False, gl=wrong)
        for i in clean[12:15]:
            add("vendor", i, good=False, vendor=apdata.vendor_name(inv[i]["vendor"]) + " Inc.")
        for i in w["still_open"][:6]:
            add("paid", i, good=False, payment=None)
        for i in w["later_paid"][:3]:
            add("payment", i, good=False, payment="PAY-%05d" % next_pay, paid_on="2026-12-04", method="ACH")
            next_pay += 1
        rng.shuffle(tasks)
        # A few sound changes are still turned down (a dispute, a hold); a few are reverted later.
        for t in tasks:
            if t["good"] and t["kind"] in ("gl", "vendor", "paid") and rng.random() < 0.07:
                t["hold"] = True
        self.next_pay = next_pay
        self.final_due = due[-1]
        return tasks

    def rounds(self, tasks, size=40):
        out = []
        for t in tasks:
            for r in out:
                if len(r) < size and all(x["key"] != t["key"] for x in r):
                    r.append(t)
                    break
            else:
                out.append([t])
        return out

    def propose(self, n, t):
        inv = self.inv[t["i"]]
        run = "ap-run-%03d" % n
        key = t["key"]
        cols = "invoice_no, status, gl_account, amount, currency, invoice_date, due_date"
        if t["kind"] == "vendor":
            cols += ", vendor"  # names have spaces: reading them taints the run (shown to reviewers)
        ok, read = self.mcp.tool("run_query", {"workbook": self.wb, "run": run,
                                               "sql": "SELECT %s FROM invoices WHERE invoice_no = '%s' LIMIT 1" % (cols, key)})
        if not ok:
            raise RuntimeError("run_query failed: %s" % json.dumps(read)[:300])
        args = {"workbook": self.wb, "run": run, "operation_id": "ap-demo-%03d" % n}
        kind = t["kind"]
        if kind == "gl":
            name = apdata.GL_NAMES[t["gl"]]
            args.update(sql="UPDATE invoices SET gl_account = $gl WHERE invoice_no = $inv",
                        params=[p("gl", t["gl"]), p("inv", key)],
                        title="Recode %s to GL %s (%s)" % (key, t["gl"], name),
                        rationale="%s is coded to GL %s (%s). Vendor %s usually books to %s %s." % (
                            key, inv["gl_account"], apdata.GL_NAMES.get(inv["gl_account"], "?"), inv["vendor"], t["gl"], name))
        elif kind == "vendor":
            args.update(sql="UPDATE invoices SET vendor = $vendor WHERE invoice_no = $inv",
                        params=[p("vendor", t["vendor"]), p("inv", key)],
                        title="Correct the vendor name on %s" % key,
                        rationale="'%s' does not match the vendor master; the closest vendor is '%s'." % (inv["vendor"], t["vendor"]))
        elif kind == "due":
            args.update(sql="UPDATE invoices SET due_date = $due WHERE invoice_no = $inv",
                        params=[p("due", t["due"], "date"), p("inv", key)],
                        title="Set the due date of %s to %s" % (key, t["due"]),
                        rationale="The due date %s does not follow the vendor's payment terms from the invoice date %s." % (
                            inv["due_date"], inv["invoice_date"]))
        elif kind == "paid":
            args.update(sql="UPDATE invoices SET status = 'paid' WHERE invoice_no = $inv AND status = 'open'",
                        params=[p("inv", key)],
                        title="Mark %s paid" % key,
                        rationale=("Payment %s settles it in full." % t["payment"]) if t["payment"] else
                        "The vendor portal shows the invoice as settled.")
        elif kind == "payment":
            args.update(table="payments", columns=apdata.PAYMENT_COLUMNS,
                        rows=[[t["payment"], key, apdata.vendor_name(inv["vendor"]), t["paid_on"], "%.2f" % inv["amount"],
                               inv["currency"], t["method"]]],
                        title="Record payment %s for %s from the bank feed" % (t["payment"], key),
                        rationale="The bank feed shows a %s of %.2f %s to %s on %s." % (
                            t["method"], inv["amount"], inv["currency"], apdata.vendor_name(inv["vendor"]), t["paid_on"]))
        elif kind == "delete":
            args.update(sql="DELETE FROM invoices WHERE invoice_no = $inv", params=[p("inv", key)],
                        title="Remove %s, a duplicate" % key, rationale="It looks like a duplicate of another invoice.")
        tool = "propose_append_rows" if kind == "payment" else "propose_sql_change"
        ok, res = self.mcp.tool(tool, args)
        t["n"] = n
        if not ok:
            t["refused"] = res.get("error") if isinstance(res, dict) else str(res)
            self.stats["refused_at_proposal"] += 1
            return
        t["cs"] = res.get("changeset")
        t["state"] = res.get("state")
        t["policy"] = res.get("policy")
        self.stats["proposed"] += 1
        if res.get("taint"):
            self.stats["tainted"] += 1
        if t["state"] == "applied":
            self.stats["applied"] += 1
            if (res.get("policy") or {}).get("auto_approved"):
                self.stats["auto_approved"] += 1
                t["auto"] = True
                t.setdefault("receipts", []).append(res.get("receipt"))
                self._receipt("change approved in advance by the trust rule", res.get("receipt"))
        self.cs.append(t)

    # ------------------------------------------------------------------ people decide

    def decide(self, who, t, approve, comment):
        path = "/api/workbooks/%s/changesets/%s/decide" % (self.wb, t["cs"])
        body = {"approve": approve}
        if comment:
            body["comment"] = comment
        try:
            res = self.s[who].post(path, body)
        except ApiError as e:
            # A decision whose reply was lost and was sent again is refused the second time;
            # read the change's state instead.
            res = self.s[who].get("/api/workbooks/%s/changesets/%s" % (self.wb, t["cs"]))
            if res.get("state") == t.get("state"):
                raise e
            res = {"state": res.get("state"), "receipt": res.get("receipt")}
        self.decisions[who] += 1
        t["state"] = res.get("state")
        t.setdefault("receipts", []).append(res.get("receipt"))
        return res

    def review(self, batch, batch_ok=False):
        rng = self.rng
        pending = [t for t in batch if t.get("cs") and t["state"] == "pending"]
        if self.stats["proposed"] and not getattr(self, "tried_self", False) and pending:
            self.tried_self = True
            t = pending[0]
            try:
                self.s["sam"].post("/api/workbooks/%s/changesets/%s/decide" % (self.wb, t["cs"]), {"approve": True})
                self.notes.append("Sam (the person the agent acts for) could approve its change: separation of duties did not hold")
            except ApiError as e:
                self.sod = "Sam Okafor tried to approve %s and was refused (HTTP %s: %s)" % (
                    t["key"], e.status, (e.body or {}).get("error", "") if isinstance(e.body, dict) else e.body)
                log(self.sod)
        batchable = []
        for t in pending:
            if not t["good"]:
                self.decide("dana", t, False, reject_reason(t, self.inv[t["i"]]))
            elif t.get("hold"):
                self.decide("dana" if rng.random() < 0.7 else "lena", t, False, rng.choice(HOLD_REASONS))
            elif t["kind"] == "payment":
                first, second = ("lena", "dana") if rng.random() < 0.6 else ("dana", "lena")
                r1 = self.decide(first, t, True, "Matches the bank feed.")
                if r1.get("state") == "pending":
                    self.decide(second, t, True, rng.choice(APPROVE_NOTES))
                    self.stats["two_person_approvals"] += 1
            elif batch_ok and t["kind"] == "paid" and len(batchable) < 10:
                batchable.append(t)
                continue
            else:
                who = "dana" if rng.random() < 0.65 else "lena"
                self.decide(who, t, True, rng.choice(APPROVE_NOTES) if rng.random() < 0.4 else None)
        if batchable:
            res = self.s["dana"].post("/api/changesets/approve",
                                      {"items": [{"workbook": self.wb, "changeset": t["cs"]} for t in batchable]})
            by_id = {r.get("changeset"): r for r in res.get("results", [])}
            for t in batchable:
                r = by_id.get(t["cs"], {})
                t["state"] = r.get("state", t["state"])
                t.setdefault("receipts", []).append(r.get("receipt"))
                self.decisions["dana"] += 1
            self.stats["batch_approved"] += sum(1 for t in batchable if t["state"] == "applied")
            if res.get("stopped"):
                self.notes.append("batch approval stopped early: %s" % json.dumps(res.get("stopped"))[:200])
            log("Dana approved %d changes in one batch sign-off" % len(batchable))
        for t in pending:
            if t["state"] == "applied":
                self.stats["applied"] += 1
                self.stats["approved_by_people"] += 1
            elif t["state"] == "rejected":
                self.stats["rejected"] += 1
            elif t["state"] == "stale":
                self.stats["stale"] += 1

    def revert_some(self, count=5):
        later_keys = {}
        for t in self.cs:
            if t.get("state") == "applied":
                later_keys.setdefault(t["key"], []).append(t["n"])
        cands = [t for t in self.cs if t.get("state") == "applied" and t["kind"] in ("gl", "vendor", "paid")
                 and max(later_keys[t["key"]]) == t["n"]]
        # Recent changes first: the workbook keeps undo data for recent revisions only.
        cands.sort(key=lambda t: -t["n"])
        cands = cands[:30]
        self.rng.shuffle(cands)
        done, refused, last_error = [], 0, None
        for t in cands:
            if len(done) >= count:
                break
            base = "/api/workbooks/%s/changesets/%s" % (self.wb, t["cs"])
            try:
                try:
                    res = self.s["dana"].post(base + "/revert", {})
                except ApiError:
                    plan = self.s["dana"].get(base + "/revert-plan")
                    res = self.s["dana"].post(base + "/revert", {"plan_digest": plan.get("digest")})
            except ApiError as e:
                refused += 1
                last_error = e
                continue
            t["state"] = res.get("state", "reverted")
            t["reverted"] = True
            t["revert_receipt"] = res.get("revert_receipt") or res.get("receipt")
            self.stats["reverted"] += 1
            done.append(t)
        log("Dana reverted %d applied changes" % len(done))
        if len(done) < count:
            self.notes.append("only %d of %d reverts went through; last refusal: %s" % (len(done), count, last_error))
        return done

    # ------------------------------------------------------------------ run

    def run(self):
        print("Setting up people, the workbook and the rules")
        self.setup_people()
        self.setup_workbook()
        self.setup_controls()
        self.setup_agent()

        print("The agent proposes; people decide")
        tasks = self.plan()
        n = 0
        rounds = self.rounds(tasks)
        for k, batch in enumerate(rounds):
            for t in batch:
                n += 1
                self.propose(n, t)
            self.review(batch, batch_ok=(k == 2))
            log("round %d: %d proposals; totals so far: %s" % (k + 1, len(batch), short(self.stats)))

        # After the payments it recorded were approved, the agent marks those invoices paid.
        done = {t["key"] for t in tasks if t["kind"] == "payment" and t["good"] and t.get("state") == "applied"}
        follow = [dict(kind="paid", i=i, key=self.inv[i]["invoice_no"], good=True, payment=t["payment"])
                  for t in tasks if t["kind"] == "payment" and t["good"] and t["key"] in done for i in [t["i"]]]
        approved_due = sum(1 for t in tasks if t["kind"] == "due" and t.get("state") == "applied")
        if approved_due < TRUSTED_DUE_FIXES:
            self.notes.append("only %d due-date fixes were approved; the trust rule's bar was lowered to match" % approved_due)
            self.rules[1]["trust"]["min_outcomes"] = max(1, approved_due)
            self.s["dana"].put("/api/spaces/%s/policy" % self.space, {"rules": self.rules})
        for batch in self.rounds(follow):
            for t in batch:
                n += 1
                self.propose(n, t)
            self.review(batch)
            log("follow-up round: %d proposals; totals so far: %s" % (len(batch), short(self.stats)))

        # The last due-date fix: the agent has earned the bar, so the rule approves it in advance.
        i, right = self.final_due
        last = dict(kind="due", i=i, key=self.inv[i]["invoice_no"], good=True, due=right)
        n += 1
        self.propose(n, last)
        if last.get("auto"):
            log("%s: due-date fix approved in advance by the trust rule" % last["key"])
        else:
            self.notes.append("the last due-date fix was not approved in advance: %s" % json.dumps(last.get("policy"))[:300])
            self.review([last])
        tasks.append(last)

        # Two attempts the rules refuse.
        oct_i = self.work["october"][3]
        locked = dict(kind="gl", i=oct_i, key=self.inv[oct_i]["invoice_no"], good=False,
                      gl=apdata.vendor_gl(self.inv[oct_i]["vendor"]) == "6900" and "6400" or "6900")
        n += 1
        self.propose(n, locked)
        delete = dict(kind="delete", i=self.work["still_open"][-1], key=self.inv[self.work["still_open"][-1]]["invoice_no"], good=False)
        n += 1
        self.propose(n, delete)
        for t, what in ((locked, "change to a locked October invoice"), (delete, "delete")):
            if t.get("refused"):
                log("%s %s: refused at proposal (%s)" % (what, t["key"], t["refused"][:120]))
            else:
                log("%s %s: became changeset %s (%s)" % (what, t["key"], t.get("cs"), t.get("state")))
                if t.get("state") == "pending":
                    self.review([t])
        self.attempts = {"locked": locked, "delete": delete}
        self.tasks = tasks
        self.reverted = self.revert_some()

    # ------------------------------------------------------------------ receipts

    def _receipt(self, label, r):
        if isinstance(r, dict) and r.get("hash"):
            self.receipts.append({"label": label, "hash": r["hash"], "seq": r.get("seq"), "kind": r.get("kind")})

    def feed_entry(self, seq):
        """One receipt from the ledger, read through a receipt feed one entry at a time.
        (A receipt's proof bundle is bigger than this machine's loopback reliably carries.)"""
        if not hasattr(self, "feed"):
            made = self.s["dana"].post("/api/receipt-feeds", {"name": "Demo receipts", "space": self.space, "from": "start"})
            self.feed = Http(self.host, self.port, bearer=made["token"])
        for _ in range(10):
            page = self.feed.get("/feeds/receipts?after=%d&limit=1" % (seq - 1))
            entries = page.get("entries") or []
            if entries:
                e = entries[0]
                return e.get("receipt", e) if isinstance(e, dict) else {}
            time.sleep(1)
        return {}

    def pick_receipts(self):
        def last_receipt(rs):
            rs = [r for r in (rs or []) if isinstance(r, dict) and r.get("hash")]
            return rs[-1] if rs else None

        first = lambda f: next((t for t in self.cs if f(t)), None)
        approved = first(lambda t: t["kind"] == "gl" and t.get("state") == "applied" and not t.get("reverted"))
        two = first(lambda t: t["kind"] == "payment" and t.get("state") == "applied")
        auto = first(lambda t: t.get("auto"))
        reverted = first(lambda t: t.get("reverted"))
        rejected = first(lambda t: t.get("state") == "rejected")
        wanted = [
            ("change approved by one person", approved, approved and last_receipt(approved.get("receipts"))),
            ("new payment approved by two people", two, two and last_receipt(two.get("receipts"))),
            ("change approved in advance by the trust rule", auto, auto and last_receipt(auto.get("receipts"))),
            ("revert of an applied change", reverted, reverted and last_receipt([reverted.get("revert_receipt")])),
            ("rejection with a reason", rejected, rejected and last_receipt(rejected.get("receipts"))),
        ]
        picks = []
        for label, t, r in wanted:
            if not r:
                self.notes.append("no receipt in the reply for: %s" % label)
                continue
            pick = {"label": "%s (%s)" % (label, t["key"]), "changeset": t["cs"], "seq": r.get("seq"), "hash": r["hash"], "kind": None}
            try:
                e = self.feed_entry(int(r["seq"]))
                pick["kind"] = e.get("kind")
                if e.get("hash") and e["hash"] != r["hash"]:
                    self.notes.append("receipt %s: the feed's hash differs from the reply's" % r["seq"])
            except (ApiError, ValueError, TypeError) as err:
                self.notes.append("could not read receipt %s from the feed: %s" % (r.get("seq"), err))
            picks.append(pick)
        return picks

    def save_sessions(self, directory):
        """Session cookies of the controller and the auditor, for `alephgrid assurance report`."""
        import os
        out = {}
        for key, name in (("dana", "demo-session.txt"), ("rui", "demo-session-auditor.txt")):
            path = os.path.join(directory, name)
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write(self.s[key].cookie)
            out[key] = path
        return out


APPROVE_NOTES = ["Checked against the vendor statement.", "Matches the remittance advice.", "Agreed with the PO.",
                 "Looks right.", "Confirmed with the AP team."]
HOLD_REASONS = ["Hold: the vendor disputes this invoice; wait for the credit note.",
                "Not yet: AP is still matching this one to the receiving report.",
                "Hold until the vendor confirms the remittance."]


def reject_reason(t, inv):
    if t["kind"] == "gl":
        right = apdata.vendor_gl(inv["vendor"])
        return "No. %s books to %s %s, not %s %s." % (apdata.vendor_name(inv["vendor"]), right, apdata.GL_NAMES[right],
                                                    t["gl"], apdata.GL_NAMES[t["gl"]])
    if t["kind"] == "vendor":
        return "The vendor master name is %s; keep it." % apdata.vendor_name(inv["vendor"])
    if t["kind"] == "paid":
        return "No payment is on file for %s; it stays open." % inv["invoice_no"]
    if t["kind"] == "payment":
        return "Duplicate: %s is already paid in full; the check on payments fails." % inv["invoice_no"]
    return "Not approved."


def _check_summary(ran):
    items = ran if isinstance(ran, list) else (ran or {}).get("checks") or (ran or {}).get("results") or []
    if not isinstance(items, list):
        return "ran"
    passed = sum(1 for c in items if isinstance(c, dict) and (c.get("ok") is True or c.get("passed") is True or c.get("state") == "pass"))
    return "%d of %d pass" % (passed, len(items))


def short(stats):
    return ", ".join("%s %d" % (k, v) for k, v in stats.items() if v and k in ("proposed", "applied", "rejected", "stale", "auto_approved"))


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--admin-email", required=True)
    ap.add_argument("--admin-password", required=True)
    ap.add_argument("--summary", required=True, help="where to write the summary JSON")
    ap.add_argument("--sessions", required=True, help="directory for the saved session cookies (mode 0600)")
    a = ap.parse_args()
    seed = Seed(a.host, a.port, a.admin_email, a.admin_password)
    started = time.time()
    seed.run()
    print("Collecting receipts")
    picks = seed.pick_receipts()
    sessions = seed.save_sessions(a.sessions)
    try:
        cp = Http(a.host, a.port).request("GET", "/log/checkpoint", raw=True)[1]
    except ApiError as e:
        cp = "unavailable: %s" % e
    summary = {
        "space": seed.space, "workbook": seed.wb, "agent_connection": seed.agent_id, "org": seed.org,
        "people": {k: {"name": v[0], "email": v[1], "role": v[2], "does": v[3]} for k, v in PEOPLE.items()},
        "password": PASSWORD, "sessions": sessions, "stats": seed.stats, "decisions": seed.decisions,
        "separation_of_duties": getattr(seed, "sod", None),
        "attempts": {k: {"invoice": t["key"], "refused": t.get("refused"), "changeset": t.get("cs"), "state": t.get("state")}
                     for k, t in seed.attempts.items()},
        "receipts": picks, "setup_receipts": seed.receipts, "checkpoint": cp, "notes": seed.notes,
        "seconds": round(time.time() - started),
    }
    with open(a.summary, "w") as f:
        json.dump(summary, f, indent=2)
    return 0


if __name__ == "__main__":
    sys.exit(main())
