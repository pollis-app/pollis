// Slows or restores the app's network (#2220) through scripts/slow-proxy.py,
// which maestro-run.sh starts for a `slow-network` flow and routes the
// simulator through (SLOW_PROXY_PORT).
//   MODE=slow  every chunk either way is held back (requests slow, never cut)
//   MODE=fast  full speed again, also on connections already open
if (MODE !== "slow" && MODE !== "fast") {
  throw new Error("unknown MODE " + MODE);
}
var r = http.get("http://127.0.0.1:" + SLOW_PROXY_PORT + "/" + MODE);
if (!r.ok || r.body !== MODE) {
  throw new Error("slow-proxy " + MODE + " failed: " + r.status + " " + r.body);
}
