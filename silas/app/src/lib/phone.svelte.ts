import { openExternal } from "./links";

/** The Silas app for Android puts this object in its own screens. */
interface Bridge {
  postMessage(message: string): void;
  onmessage: ((event: { data: string }) => void) | null;
}

declare global {
  interface Window {
    SilasPhone?: Bridge;
  }
}

export interface PhoneUpdate {
  version: string;
  /** Percent downloaded while it installs. */
  percent: number | null;
}

export interface PhoneState {
  /** The computer this phone is paired with, as `http://192.168.1.24:8740`; null before pairing. */
  address: string | null;
  connected: boolean;
  version: string;
  alerts: boolean;
  /** Android lets Silas show notifications. */
  allowed: boolean;
  /** Android may pause Silas to save battery, which delays alerts. */
  restricted: boolean;
  update: PhoneUpdate | null;
}

type Reply = { id: number; value?: unknown; error?: string; status?: number };
type Push =
  | { event: string; payload: unknown }
  | { native: "state"; state: PhoneState }
  | { native: "resync" | "unpaired" | "back" }
  | { native: "chat"; chatId: string };

export class PhoneError extends Error {
  constructor(
    readonly text: string,
    readonly status: number,
  ) {
    super(text);
  }
}

class Phone {
  /** These screens run inside the Silas app for Android. */
  readonly active = typeof window !== "undefined" && !!window.SilasPhone;
  state = $state<PhoneState | null>(null);
  onEvent: (event: string, payload: unknown) => void = () => {};
  onResync: () => void = () => {};
  onUnpaired: () => void = () => {};
  onChat: (chatId: string) => void = () => {};
  /** Goes one screen back; false when there is nowhere to go, so Android leaves the app. */
  onBack: () => boolean = () => false;
  private last = 0;
  private waiting = new Map<number, { resolve: (value: unknown) => void; reject: (error: PhoneError) => void }>();

  constructor() {
    if (this.active) window.SilasPhone!.onmessage = (event) => this.receive(JSON.parse(event.data) as Reply | Push);
  }

  call<T>(op: string, args: Record<string, unknown> = {}): Promise<T> {
    const id = ++this.last;
    return new Promise<T>((resolve, reject) => {
      this.waiting.set(id, { resolve: resolve as (value: unknown) => void, reject });
      window.SilasPhone!.postMessage(JSON.stringify({ id, op, args }));
    });
  }

  private receive(message: Reply | Push) {
    if ("id" in message) {
      const waiting = this.waiting.get(message.id);
      this.waiting.delete(message.id);
      if (message.error === undefined) waiting?.resolve(message.value ?? null);
      else waiting?.reject(new PhoneError(message.error, message.status ?? 0));
    } else if ("event" in message) {
      this.onEvent(message.event, message.payload);
    } else if (message.native === "state") {
      this.state = message.state;
    } else if (message.native === "resync") {
      this.onResync();
    } else if (message.native === "unpaired") {
      this.onUnpaired();
    } else if (message.native === "chat") {
      this.onChat(message.chatId);
    } else if (message.native === "back") {
      void this.call("back", { handled: this.onBack() });
    }
  }

  async load(): Promise<PhoneState> {
    this.state = await this.call<PhoneState>("state");
    return this.state;
  }

  /** Runs a phone command and gives the reason it failed, in words for the person. */
  async attempt(op: string, args: Record<string, unknown> = {}): Promise<string | null> {
    try {
      await this.call(op, args);
      return null;
    } catch (error) {
      return error instanceof PhoneError ? error.text : String(error);
    }
  }

  openUrl(url: string) {
    return this.active ? this.call<void>("openUrl", { url }) : openExternal(url);
  }
}

export const phone = new Phone();
