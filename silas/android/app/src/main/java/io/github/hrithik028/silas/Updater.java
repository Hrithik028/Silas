package io.github.hrithik028.silas;

import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.DigestInputStream;
import java.security.MessageDigest;
import org.json.JSONException;
import org.json.JSONObject;

/** Finds, downloads and installs new versions of the app. Android itself refuses one signed with another key. */
final class Updater {
    private static final long CHECK_EVERY_MS = 24 * 60 * 60_000L;

    private final Silas app;
    private volatile Release found;
    private volatile Integer percent;
    private volatile long checkedAt;

    Updater(Silas app) {
        this.app = app;
    }

    Object state() throws JSONException {
        Release release = found;
        if (release == null) return JSONObject.NULL;
        Integer done = percent;
        return new JSONObject().put("version", release.version).put("percent", done == null ? JSONObject.NULL : done);
    }

    void checkDaily() {
        if (System.currentTimeMillis() - checkedAt < CHECK_EVERY_MS) return;
        app.work.execute(() -> {
            try {
                check();
            } catch (Computer.Failure error) {
                // The next time the app opens checks again.
            }
        });
    }

    void check() throws Computer.Failure {
        HttpURLConnection connection = null;
        try {
            connection = get(BuildConfig.RELEASES + "/latest/download/silas-android.json");
            int status = connection.getResponseCode();
            // A release whose Android build failed has no such file.
            if (status != 200 && status != 404) throw new IOException("status " + status);
            Release newest = status == 404 ? null : Release.parse(new String(Computer.read(connection.getInputStream()), StandardCharsets.UTF_8));
            found = newest != null && newest.code > BuildConfig.VERSION_CODE ? newest : null;
            checkedAt = System.currentTimeMillis();
        } catch (IOException | JSONException error) {
            throw new Computer.Failure("Couldn't check for a new version. Check that this phone is online.", 0);
        } finally {
            if (connection != null) connection.disconnect();
        }
        app.changed();
    }

    void install() throws Computer.Failure {
        Release release = found;
        if (release == null) throw new Computer.Failure("The app is up to date.", 0);
        if (!app.getPackageManager().canRequestPackageInstalls()) {
            app.startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + app.getPackageName())).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            throw new Computer.Failure("Allow Silas to install its own updates, come back and tap Update again.", 0);
        }
        synchronized (this) {
            if (percent != null) return;
            percent = 0;
        }
        app.changed();
        File apk = new File(app.getCacheDir(), "update.apk");
        try {
            download(release, apk);
            commit(apk);
        } catch (Exception error) {
            percent = null;
            app.changed();
            throw new Computer.Failure("The update didn't download. Check that this phone is online and try again.", 0);
        } finally {
            apk.delete();
        }
    }

    /** Android ended the installation without installing the update. */
    void stopped() {
        percent = null;
        app.changed();
    }

    private void download(Release release, File apk) throws Exception {
        HttpURLConnection connection = get(release.url(BuildConfig.RELEASES));
        try {
            if (connection.getResponseCode() != 200) throw new IOException("status " + connection.getResponseCode());
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (InputStream in = new DigestInputStream(connection.getInputStream(), digest); OutputStream out = new FileOutputStream(apk)) {
                byte[] buffer = new byte[64 * 1024];
                long done = 0;
                for (int n; (n = in.read(buffer)) > 0; ) {
                    out.write(buffer, 0, n);
                    done += n;
                    int now = (int) Math.min(100, done * 100 / Math.max(1, release.size));
                    if (now != percent) {
                        percent = now;
                        app.changed();
                    }
                }
            }
            if (!Computer.hex(digest.digest()).equals(release.sha256)) throw new IOException("The download doesn't match the release.");
        } finally {
            connection.disconnect();
        }
    }

    private void commit(File apk) throws IOException {
        PackageInstaller installer = app.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(app.getPackageName());
        params.setSize(apk.length());
        // Android 12 and later then install an app's update of itself without asking.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
        int id = installer.createSession(params);
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try (InputStream in = new FileInputStream(apk); OutputStream out = session.openWrite("silas", 0, apk.length())) {
                byte[] buffer = new byte[64 * 1024];
                for (int n; (n = in.read(buffer)) > 0; ) out.write(buffer, 0, n);
                session.fsync(out);
            }
            // The installer adds its answer to this intent, so it has to be mutable.
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ? PendingIntent.FLAG_MUTABLE : 0);
            session.commit(PendingIntent.getBroadcast(app, id, new Intent(app, InstallReceiver.class), flags).getIntentSender());
        }
    }

    private static HttpURLConnection get(String url) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
        connection.setConnectTimeout(15_000);
        connection.setReadTimeout(30_000);
        connection.setUseCaches(false);
        return connection;
    }
}
