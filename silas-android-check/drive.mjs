import { execFileSync, execSync } from "node:child_process";
import { writeFileSync } from "node:fs";
const T = process.env.RUNNER_TEMP, out = `${T}/out`, pkg = "io.github.hrithik028.silas", W = process.env.GITHUB_WORKSPACE;
const sh = (c) => { try { return execSync(c, { encoding: "utf8", timeout: 60000, stdio: ["ignore", "pipe", "pipe"] }); } catch (e) { return `ERR ${e.stdout}${e.stderr}`; } };
const adb = (c) => sh(`adb shell ${JSON.stringify(c)}`);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const shot = (n) => { writeFileSync(`${out}/${n}.png`, execFileSync("adb", ["exec-out", "screencap", "-p"], { maxBuffer: 5e7 })); console.log("shot", n); };
const ok = (name, v, more = "") => console.log(v ? "PASS" : "FAIL", name, more);
const until = async (f, s = 30) => { for (let i = 0; i < s * 2; i++) { try { const v = await f(); if (v) return v; } catch {} await wait(500); } return null; };
const dump = () => { adb("uiautomator dump /sdcard/u.xml"); return adb("cat /sdcard/u.xml"); };
const tap = async (re, s = 15) => { const hit = await until(() => { for (const n of dump().match(/<node [^>]*>/g) ?? []) { const t = (/ text="([^"]*)"/.exec(n)?.[1] || "") + "|" + (/content-desc="([^"]*)"/.exec(n)?.[1] || ""); if (re.test(t)) return /bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/.exec(n); } }, s); if (!hit) return false; const [, a, b, c, d] = hit.map(Number); adb(`input tap ${(a + c) >> 1} ${(b + d) >> 1}`); return true; };
const open = () => adb(`am start -W -n ${pkg}/.MainActivity`);
// The page is driven over the debug build's DevTools socket; text and labels find what to press.
let ws, seq = 0; const calls = new Map();
const helpers = `window.q = (re, sel = "button,a,input,textarea,[role=tab],[role=menuitem]", all = false) => { const r = new RegExp(re, "i"); const hit = [...document.querySelectorAll(sel)].filter((e) => e.getClientRects().length && [e.textContent.trim(), e.getAttribute("aria-label"), e.title, e.placeholder].some((t) => t && r.test(t))); return all ? hit.at(-1) : hit[0]; };`;
const js = (code) => new Promise((resolve, reject) => { const id = ++seq; const t = setTimeout(() => reject(new Error("page didn't answer: " + code.slice(0, 80))), 10000); calls.set(id, (m) => { clearTimeout(t); m.result?.exceptionDetails ? reject(new Error(JSON.stringify(m.result.exceptionDetails.exception?.description ?? "").slice(0, 200))) : resolve(m.result?.result?.value); }); ws.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression: `(() => { ${helpers} return (${code}); })()`, returnByValue: true, awaitPromise: true, userGesture: true } })); });
const page = async () => { const okay = await until(async () => { const pid = adb(`pidof ${pkg}`).trim(); sh(`adb forward tcp:9333 localabstract:webview_devtools_remote_${pid}`); const list = await (await fetch("http://127.0.0.1:9333/json", { signal: AbortSignal.timeout(3000) })).json(); const url = list.find((t) => t.url.startsWith("https://silas"))?.webSocketDebuggerUrl; if (!url) return null; ws?.close(); ws = new WebSocket(url); ws.onmessage = (e) => { const m = JSON.parse(e.data); calls.get(m.id)?.(m); calls.delete(m.id); }; await new Promise((r, x) => { ws.onopen = r; ws.onerror = x; }); return (await js("document.readyState")) === "complete"; }, 30); if (!okay) throw new Error("no page"); };
const see = async (re, sel = "body *", s = 20) => { const v = await until(() => js(`!!q(${JSON.stringify(re)}, ${JSON.stringify(sel)})`), s); if (!v) throw new Error("not shown: " + re); return true; };
const gone = (re, s = 20) => until(async () => !(await js(`!!q(${JSON.stringify(re)}, "body *")`)), s);
const press = async (re, sel, last = false) => { await see(re, sel ?? "button,a,input,textarea,[role=tab],[role=menuitem]"); await js(`(q(${JSON.stringify(re)}, ${sel ? JSON.stringify(sel) : "undefined"}, ${last}).click(), 1)`); await wait(500); };
const fill = async (re, text) => { await see(re, "input,textarea"); await js(`((e) => { e.focus(); e.value = ${JSON.stringify(text)}; e.dispatchEvent(new Event("input", { bubbles: true })); return 1; })(q(${JSON.stringify(re)}, "input,textarea"))`); await wait(300); };
const notes = () => adb("dumpsys notification --noredact");
const token = "seed";
const pc = async (cmd, args = {}) => (await fetch(`http://127.0.0.1:8740/api/invoke/${cmd}`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` }, body: JSON.stringify(args) })).json();
const step = async (name, f) => { try { await f(); } catch (e) { ok(name, false, String(e).slice(0, 600)); try { shot(`fail-${name}`); } catch {} } };

console.log("android", adb("getprop ro.build.version.release").trim());
await step("release-build-opens", async () => {
  console.log(sh(`adb install ${T}/release.apk`)); open(); await wait(5000); shot("01-first-open"); ok("release build runs", adb(`pidof ${pkg}`).trim() && !adb("logcat -d -b crash").includes(pkg)); sh(`adb uninstall ${pkg}`);
});
console.log(sh(`adb install ${T}/old.apk`)); open(); await page();
const SCAN = "^Scan the pairing code$", MAIN = ".main *", ROW = ".sidebar button";
await step("scanner", async () => {
  await press(SCAN); ok("camera asked", await tap(/While using the app/i, 40)); await wait(6000); shot("02-scanner"); if (!(await tap(/^OK\|/, 4))) adb("input keyevent KEYCODE_BACK"); await wait(1500); console.log("on top", adb("dumpsys window | grep mCurrentFocus")); await see(SCAN, "button"); ok("back to pairing", true);
});
await step("pair", async () => {
  adb(`am force-stop ${pkg}`); open(); await page();
  const url = new URL(sh(`bash ${W}/silas-android-check/pc.sh code`).trim()); console.log("pc address", url.host);
  await press("^Type it instead$"); await fill("computer's address", "8.8.8.8"); await fill("Pairing code", "000000"); await press("^Connect$"); await see("only over your own network", "[role=alert]"); ok("public address refused", true); shot("02b-refused");
  await fill("computer's address", url.host); await fill("Pairing code", url.hash.slice(6)); await press("^Connect$");
  ok("alerts asked", await tap(/^Allow\|/)); await wait(2000); await page(); await see("Nova", ROW); await wait(2000); shot("03-chats"); ok("paired", true);
  ok("service", adb(`dumpsys activity services ${pkg}`).includes("isForeground=true"));
});
await step("chat", async () => {
  await press("Nova", ROW); await wait(1000); const at = await js(`((r) => [r.left + r.width / 2, r.top + 12, devicePixelRatio])(document.querySelector("textarea").getBoundingClientRect())`);
  console.log(adb("wm size")); const [w, h] = /(\d+)x(\d+)/.exec(adb("wm size")).slice(1).map(Number); const inner = await js("innerHeight"); const bar = (h - inner * at[2]) * 0.6; console.log("geometry", w, h, inner, at, bar);
  adb(`input tap ${Math.round(at[0] * at[2])} ${Math.round(at[1] * at[2] + bar)}`); await wait(2500); adb("input text Hello%sfrom%sthe%skeyboard"); await wait(1500); shot("04a-typing"); ok("typed with the keyboard", /from the keyboard/.test(await js(`document.querySelector("textarea").value`)));
  ok("box above keyboard", (await js("innerHeight")) < inner * 0.8); await press("^Send$"); await see("Reply from the Mac", MAIN); await wait(800); shot("04-reply"); ok("reply shown", true);
});
await step("alert", async () => {
  await fill("Message Nova", "Count slowly please"); await press("^Send$"); await wait(1000); adb("input keyevent KEYCODE_HOME");
  ok("reply alert", await until(() => /Nova replied/.test(notes()), 60)); adb("cmd statusbar expand-notifications"); await until(() => /Nova replied/.test(dump()), 15); shot("05-alert"); ok("alert tapped", await tap(/Nova replied/)); await wait(3000); shot("06-opened-from-alert"); await page(); await see("counting counting", MAIN); ok("chat open and caught up", true);
});
await step("pc-alert", async () => {
  console.log("pc focus", sh("DISPLAY=:77 bash silas-android-check/pc.sh away"));
  adb("input keyevent KEYCODE_HOME"); await wait(1000); const quill = (await pc("workspace_load")).bots.find((b) => b.name === "Quill"); const chat = await pc("chat_create", { botId: quill.id, group: false });
  console.log(JSON.stringify(await pc("message_send", { chatId: chat.id, text: "Hi there", attachments: [], replyTo: null })).slice(0, 200)); ok("alert for a chat used elsewhere", await until(() => /Quill replied/.test(notes()), 20));
  await pc("message_send", { chatId: chat.id, text: "Please make a newchat", attachments: [], replyTo: null }); ok("alert to approve", await until(() => /Quill needs your OK/.test(notes()), 20));
  adb("cmd statusbar expand-notifications"); await until(() => /needs your OK/.test(dump()), 15); shot("06b-approve"); await tap(/needs your OK/); await wait(3000); shot("06c-approve-chat"); await page(); await see("Trip plans", MAIN); shot("06c-approve-card"); await press("^Approve$", ".main button"); await wait(2500); shot("06d-approved"); ok("approved from the phone", (await pc("workspace_load")).chats.some((c) => c.title === "Trip plans"));
});
console.log(adb("logcat -d | grep -iE 'renderer|lowmemory|am_kill|Killing' | tail -12")); await step("back", async () => { adb("cmd statusbar collapse"); await wait(1000); open(); await wait(2500); if (/mInputShown=true/.test(adb("dumpsys input_method"))) { adb("input keyevent KEYCODE_BACK"); await wait(1000); } adb("input keyevent KEYCODE_BACK"); await wait(1000); shot("07-back-to-list"); await see("^New chat$", "button", 5); ok("list", true); adb("input keyevent KEYCODE_BACK"); await wait(1500); ok("left the app", !adb("dumpsys window | grep mCurrentFocus").includes(pkg)); open(); await wait(1000); });
await step("attach", async () => { await press("Nova", ROW); await press("^Add$"); await press("^Attach file$"); await wait(3000); shot("08-file-picker"); adb("input keyevent KEYCODE_BACK"); await wait(1500); ok("app back after picker", adb("dumpsys window | grep mCurrentFocus").includes(pkg)); adb("input keyevent KEYCODE_BACK"); await wait(500); });
await step("offline", async () => {
  sh("pkill -x silas"); await see("Can't reach your computer"); ok("says it can't reach", true); shot("09-offline");
  execSync(`bash ${W}/silas-android-check/pc.sh start`, { stdio: "ignore" }); ok("reconnects", await gone("Can't reach your computer", 60));
});
await step("new-address", async () => {
  adb(`am force-stop ${pkg}`); const f = `/data/data/${pkg}/shared_prefs/silas.xml`;
  adb(`run-as ${pkg} sed -i 's#http://[0-9.]*:8740#http://10.0.2.77:8740#' ${f}`); console.log(adb(`run-as ${pkg} grep address ${f}`)); open(); await page();
  const found = await until(() => /10\.0\.2\.2:8740/.test(adb(`run-as ${pkg} cat ${f}`)), 60); ok("found the computer again", found); if (!found) console.log(adb("ip addr"));
  await see("Nova", ROW, 30); ok("opened by itself", true); await wait(1500); shot("10-found-again");
});
await step("settings", async () => { await press("^Settings", ".foot button"); await press("^This phone", "[role=tab]"); await wait(800); shot("11-this-phone"); });
await step("update", async () => {
  if (!(await js(`!!q("^Update$", "button")`))) await press("^Check now$"); await see("Version 0.90.1 is ready"); await press("^Update$", "button", true); await wait(2500); shot("12-allow-installs");
  adb(`appops set ${pkg} REQUEST_INSTALL_PACKAGES allow`); await wait(1500); open(); await wait(2000); await page();
  if (!(await js(`!!q("^This phone", "[role=tab]")`))) { await press("^Settings", ".foot button"); } await press("^This phone", "[role=tab]"); if (!(await js(`!!q("^Update$", "button")`))) await press("^Check now$");
  await press("^Update$", "button", true); await wait(5000); shot("13-installing"); console.log("asked", await tap(/^(Update|Install)\|/i, 12));
  ok("updated", await until(() => adb(`dumpsys package ${pkg} | grep versionName`).includes("0.90.1"), 60)); ok("says it updated", await until(() => /Silas is updated/.test(notes()), 15)); ok("listens again", adb(`dumpsys activity services ${pkg}`).includes("isForeground=true"));
  open(); await wait(3000); await page(); await see("Nova", ROW); await wait(1000); shot("14-after-update"); ok("still paired", true);
});
const crash = adb("logcat -d -b crash"); ok("no crashes", !crash.includes(pkg), crash.slice(0, 3000)); console.log(adb("logcat -d -s Silas chromium AndroidRuntime").slice(-3000));
process.exit(0);
