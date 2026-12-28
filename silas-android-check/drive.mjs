import { _android } from "playwright";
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
const [device] = await _android.devices(); device.setDefaultTimeout(30000);
let view, p; const page = async () => { view = await device.webView({ pkg }); p = await view.page(); p.setDefaultTimeout(20000); return p; };
const notes = () => adb("dumpsys notification --noredact");
const token = "seed";
const pc = async (cmd, args = {}) => (await fetch(`http://127.0.0.1:8740/api/invoke/${cmd}`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` }, body: JSON.stringify(args) })).json();
const step = async (name, f) => { try { await f(); } catch (e) { ok(name, false, String(e).slice(0, 600)); try { shot(`fail-${name}`); } catch {} } };

console.log("android", adb("getprop ro.build.version.release").trim());
await step("release-build-opens", async () => {
  console.log(sh(`adb install ${T}/release.apk`)); open(); await wait(5000); shot("01-first-open"); ok("release build runs", adb(`pidof ${pkg}`).trim() && !adb("logcat -d -b crash").includes(pkg)); sh(`adb uninstall ${pkg}`);
});
console.log(sh(`adb install ${T}/old.apk`)); open(); await page();
await step("scanner", async () => {
  await p.getByRole("button", { name: "Scan the pairing code" }).click(); ok("camera asked", await tap(/While using the app|Allow/i)); await wait(4000); shot("02-scanner"); adb("input keyevent KEYCODE_BACK"); await wait(1500);
  ok("back to pairing", await p.getByRole("button", { name: "Scan the pairing code" }).isEnabled());
});
await step("pair", async () => {
  const url = new URL(sh(`bash ${W}/silas-android-check/pc.sh code`).trim()); console.log("pc address", url.host);
  await p.getByRole("button", { name: "Type it instead" }).click();
  await p.getByLabel("Your computer's address").fill("8.8.8.8"); await p.getByLabel("Pairing code").fill("000000"); await p.getByRole("button", { name: "Connect" }).click();
  ok("public address refused", await p.getByRole("alert").textContent());
  await p.getByLabel("Your computer's address").fill(url.host); await p.getByLabel("Pairing code").fill(url.hash.slice(6)); await p.getByRole("button", { name: "Connect" }).click();
  ok("alerts asked", await tap(/^Allow\|/)); await page(); await p.getByText("Nova").first().waitFor(); await wait(2000); shot("03-chats"); ok("paired", true);
  ok("service", adb(`dumpsys activity services ${pkg}`).includes("isForeground=true"));
});
const send = async (bot, text) => { await p.getByText(bot).first().click(); await p.locator("textarea").click(); await wait(800); await p.locator("textarea").fill(text); await wait(500); shot(`typing-${bot}`); await p.getByLabel("Send").click(); };
await step("chat", async () => { await send("Nova", "Hello from the app"); await p.locator(".main").getByText(/Reply from the Mac/).first().waitFor(); await wait(800); shot("04-reply"); ok("reply shown", true); });
await step("alert", async () => {
  await p.locator("textarea").fill("Count slowly please"); await p.getByLabel("Send").click(); await wait(1000); adb("input keyevent KEYCODE_HOME");
  ok("reply alert", await until(() => /Nova replied/.test(notes()), 60)); adb("cmd statusbar expand-notifications"); await wait(2000); shot("05-alert"); ok("alert tapped", await tap(/Nova replied/)); await wait(3000); shot("06-opened-from-alert");
  ok("chat open and caught up", await p.locator(".main").getByText(/counting counting/).first().isVisible());
});
await step("pc-alert", async () => {
  adb("input keyevent KEYCODE_HOME"); await wait(1000); const quill = (await pc("workspace_load")).bots.find((b) => b.name === "Quill"); const chat = await pc("chat_create", { botId: quill.id, group: false });
  await pc("message_send", { chatId: chat.id, text: "Hi there", attachments: [], replyTo: null }); ok("alert for a chat used elsewhere", await until(() => /Quill replied/.test(notes()), 20));
});
await step("back", async () => { open(); await wait(1500); adb("input keyevent KEYCODE_BACK"); await wait(800); shot("07-back-to-list"); ok("list", await p.getByRole("button", { name: "New chat" }).isVisible()); adb("input keyevent KEYCODE_BACK"); await wait(1500); ok("left the app", !adb("dumpsys window | grep mCurrentFocus").includes(pkg)); open(); await wait(1000); });
await step("attach", async () => { await p.getByText("Nova").first().click(); await p.getByLabel("Add", { exact: true }).click(); await p.getByText("Attach file").click(); await wait(3000); shot("08-file-picker"); adb("input keyevent KEYCODE_BACK"); await wait(1500); ok("app back after picker", adb("dumpsys window | grep mCurrentFocus").includes(pkg)); adb("input keyevent KEYCODE_BACK"); await wait(500); });
await step("offline", async () => {
  sh("pkill -x silas"); ok("says it can't reach", await until(() => p.getByText(/Can't reach your computer/).first().isVisible(), 20)); shot("09-offline");
  execSync(`bash ${W}/silas-android-check/pc.sh start`, { stdio: "ignore" }); ok("reconnects", await until(async () => !(await p.getByText(/Can't reach your computer/).first().isVisible()), 60));
});
await step("new-address", async () => {
  adb(`am force-stop ${pkg}`); const f = `/data/data/${pkg}/shared_prefs/silas.xml`;
  console.log(adb(`run-as ${pkg} sed -i 's#http://[0-9.]*:8740#http://10.0.2.77:8740#' ${f}`)); open(); await page();
  const found = await until(() => /10\.0\.2\.2:8740/.test(adb(`run-as ${pkg} cat ${f}`)), 60); ok("found the computer again", found); if (!found) console.log(adb("ip addr"));
  await until(async () => { if (await p.getByRole("button", { name: "Try again" }).isVisible()) await p.getByRole("button", { name: "Try again" }).click(); return p.getByText("Nova").first().isVisible(); }, 30); await wait(1500); shot("10-found-again");
});
await step("settings", async () => { await p.getByTitle(/settings/i).first().click(); await p.getByRole("tab", { name: "This phone" }).click(); await wait(800); shot("11-this-phone"); });
await step("update", async () => {
  await p.getByRole("button", { name: "Check now" }).click(); await p.getByText("Version 0.90.1 is ready").waitFor(); await p.getByRole("button", { name: "Update" }).last().click(); await wait(2500); shot("12-allow-installs");
  adb(`appops set ${pkg} REQUEST_INSTALL_PACKAGES allow`); open(); await wait(1500); await page().catch(() => {}); if (!(await p.getByRole("tab", { name: "This phone" }).isVisible().catch(() => false))) { await p.getByTitle(/settings/i).first().click(); } await p.getByRole("tab", { name: "This phone" }).click();
  if (!(await p.getByText("Version 0.90.1 is ready").isVisible())) await p.getByRole("button", { name: "Check now" }).click();
  await p.getByRole("button", { name: "Update" }).last().click(); await wait(5000); shot("13-installing"); console.log("asked", await tap(/^(Update|Install)\|/i, 12));
  ok("updated", await until(() => adb(`dumpsys package ${pkg} | grep versionName`).includes("0.90.1"), 60)); ok("says it updated", await until(() => /Silas is updated/.test(notes()), 15)); ok("listens again", adb(`dumpsys activity services ${pkg}`).includes("isForeground=true"));
  open(); await wait(5000); await page(); await p.getByText("Nova").first().waitFor(); shot("14-after-update"); ok("still paired", true);
});
const crash = adb("logcat -d -b crash"); ok("no crashes", !crash.includes(pkg), crash.slice(0, 3000)); console.log(adb("logcat -d -s Silas chromium AndroidRuntime").slice(-3000));
process.exit(0);
