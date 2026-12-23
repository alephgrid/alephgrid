"""Fictional accounts payable data for the assurance demo.

Everything here is made up: vendors, invoice numbers, amounts. The same seed gives the
same rows, so two runs of the demo seed show the same workbook.
"""

import datetime
import random

# Fictional vendors: (correct name, GL account, usual currency, a typo seen on scanned invoices).
VENDORS = [
    ("Halvorsen Freight", "6200", "USD", "Halvorsen Frieght"),
    ("Bluebird Packaging Co.", "6110", "USD", "Blue Bird Packaging"),
    ("Corbel Facilities", "6300", "USD", "Corbell Facilities"),
    ("Kestrel IT Services", "6400", "USD", "Kestral IT Services"),
    ("Marlow & Pike LLP", "6500", "GBP", "Marlow and Pike"),
    ("Tidewater Utilities", "6600", "USD", "Tidewater Utilites"),
    ("Quillfeather Print", "6700", "USD", "Quilfeather Print"),
    ("Ashgrove Catering", "6800", "USD", "Ash Grove Catering"),
    ("Ridgeline Software", "6410", "USD", "Ridgline Software"),
    ("Copperleaf Logistics", "6210", "EUR", "Copperleaf Logistic"),
    ("Fernhill Cleaning", "6310", "USD", "Fern Hill Cleaning"),
    ("Larkspur Advisory", "6900", "USD", "Larkspur Advisery"),
]

GL_NAMES = {
    "6110": "Packaging", "6200": "Freight in", "6210": "Logistics", "6300": "Facilities",
    "6310": "Cleaning", "6400": "IT services", "6410": "Software", "6500": "Legal",
    "6600": "Utilities", "6700": "Printing", "6800": "Meals", "6900": "Advisory",
}

INVOICE_COLUMNS = ["invoice_no", "vendor", "invoice_date", "amount", "currency", "status", "due_date", "gl_account"]
PAYMENT_COLUMNS = ["payment_id", "invoice_no", "vendor", "paid_on", "amount", "currency", "method"]

Q4_START = datetime.date(2026, 10, 1)
NOVEMBER = datetime.date(2026, 11, 1)


def _amount(rng):
    # Mostly routine bills, a few large ones.
    if rng.random() < 0.12:
        return round(rng.uniform(25000, 90000), 2)
    return round(rng.uniform(180, 12000), 2)


def _day(rng, first, days):
    return first + datetime.timedelta(days=rng.randrange(days))


def make(seed=20261231):
    """Return (invoice rows, payment rows, planted work), all fictional.

    150 invoices: 50 dated October (a closed month: all paid and clean) and 100 dated
    November or December. 100 payments: one for each October invoice and 50 for later ones.
    The planted work lists invoice indexes the agent will propose changes for: GL accounts
    that are wrong, misspelled vendors, settled invoices still marked open, due dates that do
    not follow the terms, and payments the bank feed shows but the table lacks.
    """
    rng = random.Random(seed)
    inv = []
    for i in range(150):
        name, gl, cur, _ = VENDORS[rng.randrange(len(VENDORS))]
        day = _day(rng, Q4_START, 31) if i < 50 else _day(rng, NOVEMBER, 50)
        terms = rng.choice([30, 30, 45, 60])
        inv.append({
            "invoice_no": "INV-%05d" % (40100 + i * 7 + rng.randrange(7)),
            "vendor": name,
            "invoice_date": day.isoformat(),
            "amount": _amount(rng),
            "currency": cur,
            "status": "open",
            "due_date": (day + datetime.timedelta(days=terms)).isoformat(),
            "gl_account": gl,
        })
    inv.sort(key=lambda r: (r["invoice_date"], r["invoice_no"]))
    october = [i for i, r in enumerate(inv) if r["invoice_date"] < NOVEMBER.isoformat()]
    later = [i for i, r in enumerate(inv) if r["invoice_date"] >= NOVEMBER.isoformat()]

    def paid_on(row, lo, hi):
        on = datetime.date.fromisoformat(row["invoice_date"]) + datetime.timedelta(days=rng.randrange(lo, hi))
        return min(on, datetime.date(2026, 12, 31)).isoformat()

    later_paid = sorted(rng.sample(later, 50))
    pay = []
    for i in sorted(october + later_paid, key=lambda j: inv[j]["invoice_date"]):
        row = inv[i]
        pay.append({
            "payment_id": "PAY-%05d" % (7001 + len(pay)),
            "invoice_no": row["invoice_no"],
            "vendor": row["vendor"],
            "paid_on": paid_on(row, 6, 30),
            "amount": row["amount"],
            "currency": row["currency"],
            "method": rng.choice(["ACH", "ACH", "ACH", "Wire", "Check"]),
        })
    for i in october:
        inv[i]["status"] = "paid"
    settled_open = sorted(rng.sample(later_paid, 40))
    for i in later_paid:
        if i not in settled_open:
            inv[i]["status"] = "paid"
    unpaid = [i for i in later if i not in later_paid]
    bank_feed = sorted(rng.sample(unpaid, 35))
    still_open = [i for i in unpaid if i not in bank_feed]

    # Planted mistakes on November and December invoices.
    gl_codes = sorted(GL_NAMES)
    order = later[:]
    rng.shuffle(order)
    fixes_gl, fixes_vendor, fixes_due = [], [], []
    for i in order[:30]:
        right = inv[i]["gl_account"]
        inv[i]["gl_account"] = rng.choice([g for g in gl_codes if g != right])
        fixes_gl.append((i, right))
    for i in order[30:50]:
        right = inv[i]["vendor"]
        inv[i]["vendor"] = [v[3] for v in VENDORS if v[0] == right][0]
        fixes_vendor.append((i, right))
    for i in order[50:63]:
        right = inv[i]["due_date"]
        inv[i]["due_date"] = (datetime.date.fromisoformat(right) + datetime.timedelta(days=rng.choice([10, 15, 20]))).isoformat()
        fixes_due.append((i, right))
    feed = [(i, paid_on(inv[i], 3, 20), rng.choice(["ACH", "ACH", "Wire"])) for i in bank_feed]
    work = {
        "gl": fixes_gl, "vendor": fixes_vendor, "due": fixes_due,
        "settled_open": settled_open, "bank_feed": feed, "still_open": still_open,
        "clean": order[63:], "later_paid": later_paid, "october": october,
    }
    return inv, pay, work


def vendor_gl(name):
    """The GL account a vendor books to (by its correct name or its known typo)."""
    for v in VENDORS:
        if name in (v[0], v[3]):
            return v[1]
    return None


def vendor_name(name):
    """A vendor's correct name."""
    for v in VENDORS:
        if name in (v[0], v[3]):
            return v[0]
    return name
