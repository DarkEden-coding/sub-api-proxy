// Presentation helpers for the Forecast tab (`GET /sap/api/forecast`).
import type { AccountView, ForecastPoint, UsageForecast, WindowForecast } from "../api/types.ts";
import { duration } from "./format.ts";

/** Percent of the window projected to go unused at its reset; null when the reset is past the forecast. */
export function unusedAtReset(w: WindowForecast): number | null {
  return w.used_at_reset === null ? null : Math.max(0, 100 - w.used_at_reset);
}

/** One line on what the window does next: when it fills, or where it ends before its reset. */
export function outlook(w: WindowForecast, now: string): string {
  const until = (iso: string) => duration(Date.parse(iso) - Date.parse(now));
  if (w.used_percent >= 100) return w.reset_at ? `full, resets in ${until(w.reset_at)}` : "full";
  if (w.full_at) return `full in ${until(w.full_at)}`;
  if (w.used_at_reset !== null && w.reset_at) {
    // Only a weekly window's leftover is lost for long enough to matter.
    const unused = w.kind === "weekly" ? `, ${Math.round(100 - w.used_at_reset)}% unused` : "";
    return `${Math.round(w.used_at_reset)}% at reset in ${until(w.reset_at)}${unused}`;
  }
  const last = w.points.at(-1);
  return last ? `${Math.round(last.value)}% in ${until(last.t)}` : "";
}

export interface Waste {
  account: AccountView;
  window: WindowForecast;
  /** Percent of the weekly window left unused at its reset. */
  unused: number;
  /** `unused` times the account's capacity multiplier, so plans compare. */
  units: number;
}

/** Weekly allowance projected to go unused at each reset within the forecast, largest first. */
export function weeklyWaste(forecast: UsageForecast, accounts: AccountView[]): Waste[] {
  const out: Waste[] = [];
  for (const f of forecast.accounts) {
    const account = accounts.find((a) => a.id === f.account);
    const window = f.windows.find((w) => w.kind === "weekly");
    const unused = window ? unusedAtReset(window) : null;
    if (!account || !window || unused === null) continue;
    out.push({ account, window, unused, units: (unused / 100) * account.capacity_multiplier });
  }
  return out.sort((a, b) => b.units - a.units);
}

export interface Scale {
  x: (t: number) => number;
  y: (v: number) => number;
}

/** A straight-segment SVG path through the points. */
export function linePath(points: ForecastPoint[], s: Scale): string {
  return points.map((p, i) => `${i ? "L" : "M"}${s.x(Date.parse(p.t)).toFixed(1)},${s.y(p.value).toFixed(1)}`).join("");
}

/** Local midnights strictly inside (start, end), in ms. */
export function dayTicks(start: number, end: number): number[] {
  const ticks: number[] = [];
  const d = new Date(start);
  d.setHours(24, 0, 0, 0);
  while (d.getTime() < end) {
    ticks.push(d.getTime());
    d.setDate(d.getDate() + 1);
  }
  return ticks;
}

/** The point nearest `t`, if one lies within `maxMs`. */
export function nearest(points: ForecastPoint[], t: number, maxMs: number): ForecastPoint | null {
  let best: ForecastPoint | null = null;
  let gap = maxMs;
  for (const p of points) {
    const d = Math.abs(Date.parse(p.t) - t);
    if (d <= gap) {
      best = p;
      gap = d;
    }
  }
  return best;
}
