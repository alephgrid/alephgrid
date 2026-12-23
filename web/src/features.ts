// Which groups of features this server's interface shows. One place decides; the screens ask
// `features()`. Hiding is not a security control: the server authorizes every request as before.
//
// Two things turn a group on: what the server already says (`auth`, `allow_sql`), and the names in
// `features` of GET /api/config, which the operator chooses (`--features review,governance`).

/** The part of GET /api/config read here. */
export interface FeatureConfig {
  auth?: string;
  allow_sql?: boolean;
  /** Names of groups to show, or "all". */
  features?: string[];
}

export interface Features {
  /** Signing in, the account menu, invitations, devices. */
  readonly accounts: boolean;
  /** Spaces and their members, roles, library and service tokens; the hub's sidebar. */
  readonly teams: boolean;
  /** Share, on the title row. */
  readonly sharing: boolean;
  /** Settings of the whole server. */
  readonly admin: boolean;
  /** Review: the inbox, the page of a change, what agents propose, approval requests. */
  readonly review: boolean;
  /** Receipts, evidence, assurance, checks and locks, column labels, budgets, write-back, gateways. */
  readonly governance: boolean;
  /** Warehouses nobody has tried against a real account yet, and other untested sources. */
  readonly warehouses: boolean;
  /** The SQL workspace and queries. */
  readonly sql: boolean;
}

/** The groups for one server configuration. */
export function featuresFor(c: FeatureConfig): Features {
  const listed = (name: string) => !!c.features && (c.features.includes("all") || c.features.includes(name));
  const accounts = c.auth === "accounts";
  const teams = accounts || listed("teams");
  return {
    accounts,
    teams,
    sharing: teams,
    admin: teams,
    review: listed("review"),
    governance: listed("governance"),
    warehouses: listed("warehouses"),
    sql: c.allow_sql !== false,
  };
}

let current = featuresFor({ auth: "local" });

export const features = (): Features => current;

export function applyFeatures(c: FeatureConfig): void {
  current = featuresFor(c);
}

/** Sources that work without the `warehouses` group. */
const TESTED_SOURCES = new Set(["postgres", "mysql"]);

/** Whether Get data offers this kind of source. */
export const sourceShown = (kind: string): boolean => current.warehouses || TESTED_SOURCES.has(kind);
