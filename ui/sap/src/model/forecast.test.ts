import assert from "node:assert/strict";
import test from "node:test";
import type { AccountView, UsageForecast, WindowForecast } from "../api/types.ts";
import { dayTicks, linePath, nearest, outlook, unusedAtReset, weeklyWaste } from "./forecast.ts";

const NOW = "2026-12-06T12:00:00Z";
const at = (hours: number) => new Date(Date.parse(NOW) + hours * 3_600_000).toISOString();

function weekly(over: Partial<WindowForecast>): WindowForecast {
  return {
    kind: "weekly",
    used_percent: 50,
    reset_at: at(24),
    used_at_reset: 70,
    full_at: null,
    history: [],
    points: [{ t: at(0), value: 50 }, { t: at(24), value: 0 }],
    source: "pool",
    ...over,
  };
}

test("unused allowance at the reset, none when the reset is past the forecast", () => {
  assert.equal(unusedAtReset(weekly({})), 30);
  assert.equal(unusedAtReset(weekly({ used_at_reset: 100 })), 0);
  assert.equal(unusedAtReset(weekly({ used_at_reset: null })), null);
});

test("outlook says when a window fills, or where it ends before its reset", () => {
  assert.equal(outlook(weekly({}), NOW), "70% at reset in 1 d 0 h, 30% unused");
  assert.equal(outlook(weekly({ full_at: at(5), used_at_reset: 100 }), NOW), "full in 5 h 00 m");
  assert.equal(outlook(weekly({ used_percent: 100, full_at: NOW }), NOW), "full, resets in 1 d 0 h");
  assert.equal(outlook(weekly({ reset_at: null, used_at_reset: null }), NOW), "0% in 1 d 0 h");
  assert.equal(outlook(weekly({ kind: "five_hour", reset_at: at(2), used_at_reset: 30 }), NOW), "30% at reset in 2 h 00 m");
});

test("weekly waste is weighted by plan capacity, largest first", () => {
  const account = (id: string, capacity_multiplier: number) => ({ id, capacity_multiplier }) as AccountView;
  const forecast = {
    accounts: [
      { account: "pro", share_now: 0, share_typical: 0, windows: [weekly({ used_at_reset: 40 })] },
      { account: "ultra", share_now: 0, share_typical: 0, windows: [weekly({ used_at_reset: 80 })] },
      { account: "later", share_now: 0, share_typical: 0, windows: [weekly({ used_at_reset: null })] },
    ],
  } as UsageForecast;
  const waste = weeklyWaste(forecast, [account("pro", 1), account("ultra", 20), account("later", 5)]);
  assert.deepEqual(waste.map((w) => [w.account.id, w.unused, w.units]), [["ultra", 20, 4], ["pro", 60, 0.6]]);
});

test("chart geometry", () => {
  const scale = { x: (t: number) => (t - Date.parse(NOW)) / 3_600_000, y: (v: number) => 100 - v };
  assert.equal(linePath([{ t: at(0), value: 10 }, { t: at(2), value: 40 }], scale), "M0.0,90.0L2.0,60.0");
  const pts = [{ t: at(0), value: 1 }, { t: at(1), value: 2 }];
  assert.equal(nearest(pts, Date.parse(at(0.8)), 3_600_000)?.value, 2);
  assert.equal(nearest(pts, Date.parse(at(5)), 3_600_000), null);
  const ticks = dayTicks(Date.parse(NOW), Date.parse(at(72)));
  assert.equal(ticks.length, 3);
  assert.ok(ticks.every((t) => new Date(t).getHours() === 0 && new Date(t).getMinutes() === 0));
});
