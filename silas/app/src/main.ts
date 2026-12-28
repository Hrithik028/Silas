import "./app.css";
import { mount } from "svelte";
import { phone } from "./lib/phone.svelte";
import { theme } from "./lib/theme.svelte";

theme.init();

async function start() {
  const target = document.getElementById("app")!;
  if (new URLSearchParams(location.search).has("banner")) {
    const { default: AppsBanner } = await import("./components/AppsBanner.svelte");
    target.replaceChildren();
    mount(AppsBanner, { target });
    return;
  }
  if (__SILAS_MOCK__) {
    await import("./mock/ipc");
  } else if (phone.active) {
    const { address } = await phone.load();
    if (!address) {
      const { default: Pair } = await import("./components/Pair.svelte");
      target.replaceChildren();
      mount(Pair, { target });
      return;
    }
    const [{ connectApp }, { app }] = await Promise.all([import("./lib/remote"), import("./lib/state.svelte")]);
    connectApp(() => app.resync());
    phone.onBack = () => app.goBack();
    phone.onChat = (chatId) => void app.openChatById(chatId);
  } else if (!("__TAURI_INTERNALS__" in window)) {
    const { connect, storedToken } = await import("./lib/remote");
    const token = storedToken();
    if (!token) {
      const { default: Pair } = await import("./components/Pair.svelte");
      target.replaceChildren();
      mount(Pair, { target });
      return;
    }
    const { app } = await import("./lib/state.svelte");
    connect(token, () => app.resync());
  }
  const { default: App } = await import("./App.svelte");
  target.replaceChildren();
  mount(App, { target });
}

void start();
