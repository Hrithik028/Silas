package io.github.hrithik028.silas;

import android.app.Application;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Everything that outlives the screen: the connection to the computer, alerts and updates. */
public final class Silas extends Application {
    private static final long UPGRADE_EVERY_MS = 60_000;

    /** The open screen. Called on the main thread. */
    interface Screen {
        void event(String json);

        void missed();

        void unpaired();

        void changed();
    }

    final Handler main = new Handler(Looper.getMainLooper());
    final ExecutorService work = Executors.newCachedThreadPool();
    Saved saved;
    Alerts alerts;
    Link link;
    Updater updater;
    /** Null while Silas is in the background. Android can take seconds to say that it went there. */
    volatile Screen screen;
    /** The person is using Silas right now, so nothing needs an alert. */
    volatile boolean inUse;

    static Silas of(Context context) {
        return (Silas) context.getApplicationContext();
    }

    @Override
    public void onCreate() {
        super.onCreate();
        saved = new Saved(this);
        alerts = new Alerts(this);
        link = new Link(this);
        updater = new Updater(this);
    }

    /** Tells the open screen that the connection, alerts or update changed. */
    void changed() {
        main.post(() -> {
            if (screen != null) screen.changed();
        });
    }

    void show(Screen now) {
        screen = now;
        link.refresh();
    }

    private long upgradeTried;

    /**
     * The computer this phone is paired with, or null. A pairing from before Silas encrypted connections moves to
     * encryption here once the computer can do it. May wait for the network.
     */
    synchronized Pairing paired() {
        Pairing now = saved.pairing();
        if (now == null || !now.open() || System.currentTimeMillis() - upgradeTried < UPGRADE_EVERY_MS) return now;
        Pairing secure = Computer.recognize("https" + now.address.substring("http".length()), now.token, 3_000);
        upgradeTried = secure == null ? System.currentTimeMillis() : 0;
        if (secure != null) saved.replace(now, secure);
        return saved.pairing();
    }

    void unpair() {
        saved.clear();
        alerts.clear();
        link.refresh();
        LinkService.refresh(this);
        main.post(() -> {
            if (screen != null) screen.unpaired();
        });
    }
}
