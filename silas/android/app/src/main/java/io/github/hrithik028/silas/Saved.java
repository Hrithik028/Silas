package io.github.hrithik028.silas;

import android.content.Context;
import android.content.SharedPreferences;

/** What the app keeps on the phone: which computer it is paired with and whether alerts are on. */
final class Saved {
    private final SharedPreferences store;
    private Pairing pairing;

    Saved(Context context) {
        store = context.getSharedPreferences("silas", Context.MODE_PRIVATE);
        String address = store.getString("address", null);
        String sealed = store.getString("sealed", null);
        String token = sealed == null ? store.getString("token", null) : Sealed.open(sealed);
        if (address == null || token == null) return;
        pairing = new Pairing(address, token, store.getString("key", null));
        if (sealed == null) pairing(pairing);
    }

    synchronized Pairing pairing() {
        return pairing;
    }

    synchronized void pairing(Pairing now) {
        pairing = now;
        String sealed = Sealed.seal(now.token);
        store.edit()
                .putString("address", now.address)
                .putString("key", now.key)
                .putString("sealed", sealed)
                // Some phones' key stores are broken; the app's private storage still keeps other apps out.
                .putString("token", sealed == null ? now.token : null)
                .apply();
    }

    /** Replaces {@code old}, unless the phone was paired again or disconnected in the meantime. */
    synchronized boolean replace(Pairing old, Pairing now) {
        if (pairing != old) return false;
        pairing(now);
        return true;
    }

    boolean alerts() {
        return store.getBoolean("alerts", false);
    }

    void alerts(boolean on) {
        store.edit().putBoolean("alerts", on).apply();
    }

    synchronized void clear() {
        pairing = null;
        store.edit().clear().apply();
    }
}
