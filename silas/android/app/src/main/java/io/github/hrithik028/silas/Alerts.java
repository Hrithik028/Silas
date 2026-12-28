package io.github.hrithik028.silas;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.net.Uri;
import java.util.HashMap;
import java.util.Map;
import org.json.JSONArray;
import org.json.JSONObject;

/** The phone's notifications. */
final class Alerts {
    static final String CHAT = "chat";
    private static final String CHANNEL = "alerts";
    private static final String LINK_CHANNEL = "link";
    private static final int ALERT = 1;
    private static final int UPDATED = 2;

    final AlertRules rules = new AlertRules(this::name, android.os.SystemClock::elapsedRealtime);
    private final Silas app;
    private final NotificationManager manager;
    private final Map<String, String> names = new HashMap<>();

    Alerts(Silas app) {
        this.app = app;
        manager = app.getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(CHANNEL, app.getString(R.string.channel_alerts), NotificationManager.IMPORTANCE_HIGH));
        NotificationChannel link = new NotificationChannel(LINK_CHANNEL, app.getString(R.string.channel_link), NotificationManager.IMPORTANCE_MIN);
        link.setShowBadge(false);
        manager.createNotificationChannel(link);
    }

    boolean allowed() {
        return manager.areNotificationsEnabled() && manager.getNotificationChannel(CHANNEL).getImportance() != NotificationManager.IMPORTANCE_NONE;
    }

    void event(String json) {
        AlertRules.Alert alert = rules.from(json);
        if (alert == null || app.screen != null || !app.saved.alerts()) return;
        manager.notify(alert.chatId, ALERT, builder(CHANNEL, alert.chatId)
                .setContentTitle(alert.title)
                .setContentText(alert.body)
                .setStyle(new Notification.BigTextStyle().bigText(alert.body))
                .setCategory(Notification.CATEGORY_MESSAGE)
                .setAutoCancel(true)
                .build());
    }

    Notification link() {
        return builder(LINK_CHANNEL, null)
                .setContentTitle("Listening for your bots")
                .setCategory(Notification.CATEGORY_SERVICE)
                .setOngoing(true)
                .build();
    }

    void updated() {
        manager.notify(UPDATED, builder(CHANNEL, null)
                .setContentTitle("Silas is updated")
                .setContentText("Version " + BuildConfig.VERSION_NAME + " is installed. Tap to open it.")
                .setAutoCancel(true)
                .build());
    }

    /** Removes alerts the person no longer needs; the connection's own notification stays. */
    void clear() {
        for (android.service.notification.StatusBarNotification shown : manager.getActiveNotifications()) {
            if (shown.getId() == ALERT || shown.getId() == UPDATED) manager.cancel(shown.getTag(), shown.getId());
        }
    }

    private Notification.Builder builder(String channel, String chatId) {
        Intent open = new Intent(app, MainActivity.class).setAction(Intent.ACTION_MAIN).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        // Two pending intents are the same one unless their data differs; extras don't count.
        if (chatId != null) open.putExtra(CHAT, chatId).setData(Uri.fromParts("silas-chat", chatId, null));
        return new Notification.Builder(app, channel)
                .setSmallIcon(R.drawable.ic_notification)
                .setColor(app.getColor(R.color.platinum))
                .setContentIntent(PendingIntent.getActivity(app, 0, open, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
    }

    /** Runs on the connection's thread. */
    private String name(String botId) {
        if (!names.containsKey(botId)) {
            try {
                Object workspace = Computer.invoke(app.saved.address(), app.saved.token(), "workspace_load", "{}");
                JSONArray bots = ((JSONObject) workspace).getJSONArray("bots");
                for (int i = 0; i < bots.length(); i++) names.put(bots.getJSONObject(i).getString("id"), bots.getJSONObject(i).getString("name"));
            } catch (Exception error) {
                return null;
            }
        }
        return names.get(botId);
    }
}
