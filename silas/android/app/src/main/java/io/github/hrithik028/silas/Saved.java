package io.github.hrithik028.silas;

import android.content.Context;
import android.content.SharedPreferences;

/** What the app keeps on the phone: which computer it is paired with and whether alerts are on. */
final class Saved {
    private final SharedPreferences store;

    Saved(Context context) {
        store = context.getSharedPreferences("silas", Context.MODE_PRIVATE);
    }

    String address() {
        return store.getString("address", null);
    }

    String token() {
        return store.getString("token", null);
    }

    boolean alerts() {
        return store.getBoolean("alerts", false);
    }

    void pair(String address, String token) {
        store.edit().putString("address", address).putString("token", token).apply();
    }

    void address(String address) {
        store.edit().putString("address", address).apply();
    }

    void alerts(boolean on) {
        store.edit().putBoolean("alerts", on).apply();
    }

    void clear() {
        store.edit().clear().apply();
    }
}
