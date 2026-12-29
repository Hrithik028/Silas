package io.github.hrithik028.silas;

import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

/** Keeps the app running in the background, so alerts from the computer arrive. */
public final class LinkService extends Service {
    private static final int ID = 10;

    /** Starts or stops the service to match what the person chose. */
    static void refresh(Context context) {
        Silas app = Silas.of(context);
        Intent service = new Intent(app, LinkService.class);
        if (app.saved.pairing() == null || !app.saved.alerts() || !app.alerts.allowed()) {
            app.stopService(service);
            return;
        }
        try {
            app.startForegroundService(service);
        } catch (IllegalStateException error) {
            // Android refuses this from the background; opening the app starts it.
            Log.w("Silas", "Could not start listening for alerts", error);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        Silas app = Silas.of(this);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(ID, app.alerts.link(), ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING);
        } else {
            startForeground(ID, app.alerts.link());
        }
        app.link.refresh();
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
