package io.github.hrithik028.silas;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Listens for alerts again after the phone restarts or the app updates. */
public final class StartReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (Intent.ACTION_MY_PACKAGE_REPLACED.equals(intent.getAction())) Silas.of(context).alerts.updated();
        LinkService.refresh(context);
    }
}
