// Mirrors crates/sap-core/src/api.rs and the enums it references. Keys are snake_case and
// times are RFC 3339 strings, exactly as the server serializes them.

export type Provider = "claude" | "codex";
export type NodeId = string;
export type AccountId = string;
/** `"<provider>:<id>"`, for example `claude:7fe0…` or `claude:<session>/<agent>`. */
export type ThreadKey = `${Provider}:${string}`;
export type Timestamp = string;

export type WindowKind = "five_hour" | "weekly" | { other: string };
export type ObservationSource = "passive" | "probe";
export type CapacitySource = "default" | "plan" | "learned" | "override";
export type ClientKind = "claude_code" | "codex_cli" | "other";
export type LineageKind = "root" | "subagent" | "fork";
export type NodeRole = "primary" | "fallback";
export type NodeState = "serving" | "starting" | "degraded" | "draining";
export type AccountState = "active" | "idle" | "cooling" | "exhausted" | "disabled" | "login_needed";
export type EventKind =
  | "thread_assigned"
  | "thread_moved"
  | "compaction"
  | "failover"
  | "failback"
  | "sync_conflict"
  | "account_state"
  | "login_change";

export interface FlowSnapshot {
  now: Timestamp;
  /** The node that produced this snapshot. */
  node: NodeId;
  nodes: NodeView[];
  accounts: AccountView[];
  /** Only active threads. */
  threads: ThreadView[];
  /** Most recent first. */
  events: EventView[];
  stats: StatsView;
  open_conflicts: number;
}

export interface AccountView {
  id: AccountId;
  provider: Provider;
  label: string;
  email: string | null;
  plan: string | null;
  capacity_multiplier: number;
  capacity_source: CapacitySource;
  priority: number;
  state: AccountState;
  /** Share of new threads, 0 to 100 per provider. */
  weight_percent: number;
  windows: WindowView[];
  active_threads: number;
  /** When an exhausted or cooling account becomes usable, if known. */
  available_at: Timestamp | null;
  login_needed_on: NodeId[];
  /** This account's login on every server: the answering one first, then its peers. */
  logins: NodeLogin[];
  /** Quota data is missing or stale. */
  stale: boolean;
  /** Manual usage resets, as last read by a quota refresh on this node. */
  resets?: ResetsView;
}

/** `unknown`: the server has not reported recently, or runs an older version. */
export type LoginState = "signed_in" | "login_needed" | "missing" | "unknown";

export interface NodeLogin {
  node: NodeId;
  state: LoginState;
}

export interface ResetsView {
  checked_at: Timestamp;
  /** Resets left across every grant or credit that has not expired. */
  available: number;
  /** Why no reset can be used now; null when one can. */
  blocked: string | null;
  credits: ResetCreditView[];
  /** The last read failed; the other fields are from the read before it. */
  error: string | null;
}

export interface ResetCreditView {
  label: string | null;
  left: number;
  /** Null for single-use credits. */
  total: number | null;
  expires_at: Timestamp | null;
}

export type ResetOutcome =
  | "reset"
  | "already_used"
  | "not_limited"
  | "cooldown"
  | "ineligible"
  | "unavailable"
  | "rate_limited"
  | "unauthorized"
  | "not_confirmed";

export interface ResetResult {
  outcome: ResetOutcome;
  message: string;
  account: AccountView;
}

export interface WindowView {
  kind: WindowKind;
  used_percent: number;
  reset_at: Timestamp | null;
  observed_at: Timestamp;
  source: ObservationSource;
}

export interface ThreadView {
  key: ThreadKey;
  client: ClientKind;
  /** Client machine, from the local router. */
  machine: string | null;
  title: string | null;
  lineage: LineageKind;
  parent: ThreadKey | null;
  /** Claude agent type or Codex agent path. */
  agent_label: string | null;
  account: AccountId | null;
  /** Human label from `routing::Reason::label`. */
  reason: string | null;
  serving_node: NodeId | null;
  streaming: boolean;
  cache_hit_percent: number | null;
  compactions: number;
  requests: number;
  first_seen: Timestamp;
  last_seen: Timestamp;
}

export interface NodeView {
  id: NodeId;
  role: NodeRole | null;
  state: NodeState | null;
  /** Reachable from the node producing the snapshot. */
  reachable: boolean;
  version: string | null;
  requests_per_minute: number | null;
  open_streams: number | null;
  added_latency_p50_ms: number | null;
  rss_bytes: number | null;
  sync_lag_secs: number | null;
  last_failover_at: Timestamp | null;
  last_seen: Timestamp | null;
  telemetry_observed_at?: Timestamp | null;
  telemetry_received_at?: Timestamp | null;
  telemetry_stale?: boolean;
}

export interface EventView {
  id: string;
  at: Timestamp;
  kind: EventKind;
  message: string;
  node: NodeId;
  thread: ThreadKey | null;
  account: AccountId | null;
}

export interface StatsView {
  requests_3h: number;
  cache_hit_percent_3h: number | null;
  added_latency_p50_ms: number | null;
  rss_bytes: number | null;
  /** Fifteen-minute buckets over the last three hours, oldest first. */
  series: SeriesPoint[];
}

export interface SeriesPoint {
  start: Timestamp;
  requests: number;
  cache_read_tokens: number;
  input_tokens: number;
}

/** Fields to change; absent keys stay as they are. */
export interface AccountPatch {
  label?: string;
  disabled?: boolean;
  priority?: number;
  /** A number sets the override, `null` clears it, an absent key leaves it. */
  capacity_override?: number | null;
}

export interface LoginRequest {
  provider: Provider;
  /** Re-login an existing account on this node; null adds a new account. */
  account: AccountId | null;
  callback_relay?: boolean;
  /** Sign in on this server instead of the one answering; it forwards the callback. */
  node?: NodeId | null;
}

export interface LoginStart {
  url: string;
  login_id: string;
  callback_relay?: boolean;
}

export interface AccountHistory {
  account: AccountId;
  samples: HistoryPoint[];
}

export interface HistoryPoint {
  t: Timestamp;
  five_hour_used_percent: number | null;
  weekly_used_percent: number | null;
}

/** `GET /sap/api/forecast`: projected use of every account over the next week. */
export interface UsageForecast {
  now: Timestamp;
  horizon_hours: number;
  /** Pool demand per hour in token units (output 5, cache write 1.25, cache read 0.05, input 1, per million). */
  demand_history: ForecastPoint[];
  demand: ForecastPoint[];
  /** When every account is projected to be blocked, if within the horizon. */
  unserved_from: Timestamp | null;
  accounts: AccountForecast[];
}

export interface ForecastPoint {
  t: Timestamp;
  value: number;
}

export interface AccountForecast {
  account: AccountId;
  /** Share of pool demand now and over the last day or so, 0 to 1. */
  share_now: number;
  share_typical: number;
  /** Hours of taking every new thread the account needs to use the rest of its weekly allowance; routing drains it this long before the reset. */
  drain_hours: number | null;
  /** When the account starts taking every new thread before its weekly reset. */
  drain_from: Timestamp | null;
  windows: WindowForecast[];
}

export interface WindowForecast {
  kind: WindowKind;
  used_percent: number;
  reset_at: Timestamp | null;
  /** Projected use just before `reset_at`, when it falls within the horizon. */
  used_at_reset: number | null;
  full_at: Timestamp | null;
  /** Readings over the last three days, hourly. */
  history: ForecastPoint[];
  /** Projected use, hourly from now. */
  points: ForecastPoint[];
  /** `pool`: from the account's share of pool demand; `own`: from the window's own pace. */
  source: "pool" | "own";
}

export interface AssignRequest {
  account: AccountId;
}

export interface ResolveRequest {
  /** Keep the value from this node. */
  keep: NodeId;
}

export interface ApiError {
  error: string;
  message: string;
}

// sap-core/src/sync.rs and hlc.rs, as served by /sap/api/conflicts.

export type SyncTable =
  | "accounts"
  | "settings"
  | "client_access"
  | "threads"
  | "quota_observations"
  | "usage_buckets"
  | "events"
  | "conflicts";

export interface Hlc {
  wall_ms: number;
  counter: number;
  node: NodeId;
}

export interface ConflictSide {
  node: NodeId;
  hlc: Hlc;
  value: unknown;
}

export interface Conflict {
  id: string;
  table: SyncTable;
  key: string;
  field: string;
  /** The value currently applied (the higher HLC) and the one it replaced. */
  applied: ConflictSide;
  other: ConflictSide;
  detected_at: Timestamp;
  resolved: boolean;
}

/** One group of `GET /v8/management/observability/usage/history`; dollars are API-equivalent. */
export interface UsageSum {
  requests: number;
  failed: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_usd: number;
  cost_by_type_usd: { input: number; cache_read: number; cache_write: number; output: number };
  cost_without_cache_usd: number;
  savings_usd: number;
  unpriced_requests: number;
}

export interface UsageDay extends UsageSum {
  date: string;
}

export interface UsageModel extends UsageSum {
  model: string;
  provider: string;
  priced: boolean;
}

/** Median and 90th percentile; null when the group has no samples. */
export interface Spread {
  p50: number;
  p90: number;
}

/** Speed over a group's successful streamed requests. */
export interface UsageSpeedFigures {
  /** Every request in the group, including failed and buffered ones. */
  requests: number;
  /** Requests with a time to first token. */
  samples: number;
  /** Of those, requests with enough output for a token rate. */
  tps_samples: number;
  ttft_ms: Spread | null;
  /** Output tokens per second after the first token. */
  tps: Spread | null;
}

export interface UsageSpeed extends UsageSpeedFigures {
  provider: string;
  /** The credential's auth index, the same value as `AccountView.id`; empty for older history. */
  account: string;
  models: (UsageSpeedFigures & { model: string })[];
}

export interface UsageRequest {
  /** Unix milliseconds. */
  at: number;
  request_id: string;
  model: string;
  provider: string;
  failed: boolean;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  /** Null when no price is known for the model. */
  cost_usd: number | null;
  savings_usd: number | null;
}

export interface UsageHistory {
  prices: { source: "online" | "built-in"; updated_at: number | null };
  statistics_enabled: boolean;
  totals: UsageSum;
  days: UsageDay[];
  models: UsageModel[];
  /** Absent from servers that predate speed tracking. */
  speed?: UsageSpeed[];
  recent: UsageRequest[];
}
