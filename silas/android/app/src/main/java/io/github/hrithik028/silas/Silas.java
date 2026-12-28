package io.github.hrithik028.silas;

import android.app.Application;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Everything that outlives the screen: the connection to the computer, alerts and updates. */
public final class Silas extends Application {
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
