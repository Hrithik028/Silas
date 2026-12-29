package io.github.hrithik028.silas;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.PowerManager;
import android.provider.Settings;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.TextView;
import androidx.activity.ComponentActivity;
import androidx.activity.EdgeToEdge;
import androidx.activity.OnBackPressedCallback;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.webkit.JavaScriptReplyProxy;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import com.journeyapps.barcodescanner.ScanContract;
import com.journeyapps.barcodescanner.ScanOptions;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import org.json.JSONException;
import org.json.JSONObject;

/** Silas's screens, and what they can ask of the phone. */
public final class MainActivity extends ComponentActivity implements Silas.Screen {
    private static final long BACK_ANSWER_MS = 600;

    private Silas app;
    private FrameLayout root;
    private WebView web;
    private JavaScriptReplyProxy page;
    /** The page asked for events; until then it loads everything itself. */
    private boolean ready;
    private boolean missed;
    private String chat;
    private ValueCallback<Uri[]> choosing;
    private Integer scanning;
    /** What the scanned pairing code says about the computer; the page only shows its address and digits. */
    private volatile Address scanned;
    private Runnable leaving;
    private boolean pairing;

    private final ActivityResultLauncher<ScanOptions> scanner = registerForActivityResult(new ScanContract(), result -> scanned(result.getContents()));
    private final ActivityResultLauncher<Intent> chooser = registerForActivityResult(new ActivityResultContracts.StartActivityForResult(), result -> {
        if (choosing != null) choosing.onReceiveValue(result.getResultCode() == Activity.RESULT_OK ? files(result.getData()) : null);
        choosing = null;
    });
    private final ActivityResultLauncher<String> notifications = registerForActivityResult(new ActivityResultContracts.RequestPermission(), allowed -> {
        // Saying no right after pairing turns alerts off; saying no to the switch leaves it on with a way to allow them.
        alerts(allowed || !pairing);
        pairing = false;
    });

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        app = Silas.of(this);
        EdgeToEdge.enable(this);
        root = new FrameLayout(this);
        root.setBackgroundColor(getColor(R.color.night));
        ViewCompat.setOnApplyWindowInsetsListener(root, (view, insets) -> {
            Insets edge = insets.getInsets(WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout() | WindowInsetsCompat.Type.ime());
            view.setPadding(edge.left, edge.top, edge.right, edge.bottom);
            return WindowInsetsCompat.CONSUMED;
        });
        setContentView(root);
        light(false);
        getOnBackPressedDispatcher().addCallback(this, new OnBackPressedCallback(true) {
            @Override
            public void handleOnBackPressed() {
                back();
            }
        });
        opened(getIntent());
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
            load();
        } else {
            TextView note = new TextView(this);
            note.setText("Update Android System WebView in the Play Store, then open Silas again.");
            note.setTextSize(18);
            note.setPadding(64, 160, 64, 64);
            root.addView(note);
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private void load() {
        Screens screens = new Screens(getAssets());
        ready = false;
        page = null;
        web = new WebView(this);
        web.setBackgroundColor(getColor(R.color.night));
        web.setOverScrollMode(WebView.OVER_SCROLL_NEVER);
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        WebView.setWebContentsDebuggingEnabled((getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0);
        web.setWebViewClient(new WebViewClient() {
            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                return screens.get(request.getUrl());
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                if (Screens.owns(request.getUrl())) return false;
                browse(request.getUrl().toString());
                return true;
            }

            @Override
            public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
                root.removeView(view);
                view.destroy();
                load();
                return true;
            }
        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> answer, FileChooserParams params) {
                if (choosing != null) choosing.onReceiveValue(null);
                choosing = answer;
                try {
                    chooser.launch(params.createIntent().putExtra(Intent.EXTRA_ALLOW_MULTIPLE, params.getMode() == FileChooserParams.MODE_OPEN_MULTIPLE));
                    return true;
                } catch (ActivityNotFoundException error) {
                    choosing = null;
                    return false;
                }
            }
        });
        // Security invariant: only the app's own screens can ask the phone or the computer for anything.
        WebViewCompat.addWebMessageListener(web, "SilasPhone", Collections.singleton(Screens.ORIGIN), (view, message, origin, mainFrame, reply) -> {
            if (mainFrame && message.getData() != null) asked(message.getData(), reply);
        });
        root.addView(web, new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        web.loadUrl(Screens.ORIGIN + "/");
    }

    @Override
    protected void onStart() {
        super.onStart();
        app.show(this);
        app.updater.checkDaily();
        LinkService.refresh(this);
        if (web != null) web.onResume();
        if (missed && app.link.connected()) missed();
        changed();
    }

    @Override
    protected void onResume() {
        super.onResume();
        app.inUse = true;
        app.alerts.clear();
    }

    @Override
    protected void onPause() {
        super.onPause();
        app.inUse = false;
    }

    @Override
    protected void onStop() {
        super.onStop();
        if (web != null) web.onPause();
        // Events that arrive from here on only become alerts, so the page catches up when it is shown again.
        missed = true;
        app.show(null);
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        if (web != null) web.destroy();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        opened(intent);
        openChat();
    }

    private void opened(Intent intent) {
        String id = intent.getStringExtra(Alerts.CHAT);
        if (id != null) chat = id;
    }

    private void openChat() {
        if (!ready || chat == null) return;
        push(json("native", "chat", "chatId", chat));
        chat = null;
    }

    @Override
    public void event(String json) {
        if (ready) push(json);
    }

    @Override
    public void missed() {
        if (ready) {
            push(json("native", "resync"));
            missed = false;
        }
    }

    @Override
    public void unpaired() {
        push(json("native", "unpaired"));
    }

    @Override
    public void changed() {
        push(json("native", "state", "state", state()));
    }

    private void push(Object message) {
        if (page != null) page.postMessage(message.toString());
    }

    private JSONObject state() {
        PowerManager power = getSystemService(PowerManager.class);
        Pairing paired = app.saved.pairing();
        try {
            return new JSONObject()
                    .put("address", paired == null ? JSONObject.NULL : paired.address)
                    .put("connected", app.link.connected())
                    .put("version", BuildConfig.VERSION_NAME)
                    .put("alerts", app.saved.alerts())
                    .put("allowed", app.alerts.allowed())
                    .put("restricted", !power.isIgnoringBatteryOptimizations(getPackageName()))
                    .put("update", app.updater.state());
        } catch (JSONException error) {
            throw new IllegalStateException(error);
        }
    }

    private static JSONObject json(Object... pairs) {
        JSONObject out = new JSONObject();
        try {
            for (int i = 0; i < pairs.length; i += 2) out.put((String) pairs[i], pairs[i + 1]);
        } catch (JSONException error) {
            throw new IllegalStateException(error);
        }
        return out;
    }

    private interface Job {
        Object run() throws Computer.Failure, JSONException;
    }

    private void asked(String data, JavaScriptReplyProxy reply) {
        page = reply;
        try {
            JSONObject request = new JSONObject(data);
            int id = request.getInt("id");
            JSONObject args = request.getJSONObject("args");
            switch (request.getString("op")) {
                case "state":
                    answer(reply, id, state());
                    break;
                case "ready":
                    ready = true;
                    missed = false;
                    answer(reply, id, null);
                    openChat();
                    break;
                case "invoke":
                    background(reply, id, () -> invoke(args.getString("cmd"), args.getJSONObject("args")));
                    break;
                case "scan":
                    scanning = id;
                    scanner.launch(new ScanOptions().setCaptureActivity(ScanActivity.class).setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt(getString(R.string.scan_prompt)).setBeepEnabled(false).setOrientationLocked(false));
                    break;
                case "pair":
                    background(reply, id, () -> pair(args.getString("address"), args.getString("code")));
                    break;
                case "address":
                    background(reply, id, () -> address(args.getString("address")));
                    break;
                case "forget":
                    app.unpair();
                    answer(reply, id, null);
                    break;
                case "alerts":
                    if (args.getBoolean("on")) askAlerts();
                    else alerts(false);
                    answer(reply, id, null);
                    break;
                case "notificationSettings":
                    startActivity(new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName()));
                    answer(reply, id, null);
                    break;
                case "unrestrict":
                    unrestrict();
                    answer(reply, id, null);
                    break;
                case "updateCheck":
                    background(reply, id, () -> {
                        app.updater.check();
                        return null;
                    });
                    break;
                case "updateInstall":
                    background(reply, id, () -> {
                        app.updater.install();
                        return null;
                    });
                    break;
                case "openUrl":
                    browse(args.getString("url"));
                    answer(reply, id, null);
                    break;
                case "theme":
                    light(args.getBoolean("light"));
                    answer(reply, id, null);
                    break;
                case "back":
                    if (leaving != null) app.main.removeCallbacks(leaving);
                    leaving = null;
                    if (!args.getBoolean("handled")) moveTaskToBack(true);
                    answer(reply, id, null);
                    break;
                default:
                    fail(reply, id, "This phone can't do that.", 0);
            }
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    private void answer(JavaScriptReplyProxy reply, int id, Object value) {
        reply.postMessage(json("id", id, "value", value == null ? JSONObject.NULL : value).toString());
    }

    private void fail(JavaScriptReplyProxy reply, int id, String text, int status) {
        reply.postMessage(json("id", id, "error", text, "status", status).toString());
    }

    private void background(JavaScriptReplyProxy reply, int id, Job job) {
        app.work.execute(() -> {
            try {
                Object value = job.run();
                app.main.post(() -> answer(reply, id, value));
            } catch (Computer.Failure error) {
                app.main.post(() -> fail(reply, id, error.getMessage(), error.status));
            } catch (JSONException error) {
                app.main.post(() -> fail(reply, id, "Something went wrong on this phone.", 0));
            }
        });
    }

    private Object invoke(String command, JSONObject args) throws Computer.Failure {
        Pairing paired = app.paired();
        if (paired == null) throw new Computer.Failure("Pair this phone again.", 401);
        if (command.equals("message_send") || command.equals("group_send")) app.alerts.rules.wrote(args.optString("chatId"));
        return Computer.invoke(paired, command, args.toString());
    }

    private Object pair(String typed, String code) throws Computer.Failure {
        Address to = parse(typed);
        Address coded = scanned;
        if (to.key == null && coded != null && coded.base.equals(to.base) && code.equals(coded.code)) to = coded;
        String maker = Build.MANUFACTURER.isEmpty() ? "" : Build.MANUFACTURER.substring(0, 1).toUpperCase(Locale.ROOT) + Build.MANUFACTURER.substring(1);
        String name = Build.MODEL.toLowerCase(Locale.ROOT).startsWith(maker.toLowerCase(Locale.ROOT)) ? Build.MODEL : maker + " " + Build.MODEL;
        app.saved.pairing(Computer.pair(to, code, name));
        scanned = null;
        app.main.post(() -> {
            app.link.restart();
            pairing = true;
            askAlerts();
        });
        return null;
    }

    private Object address(String typed) throws Computer.Failure {
        Address to = parse(typed);
        Pairing paired = app.saved.pairing();
        Pairing found = paired == null ? null : Computer.recognize(to, paired.token);
        if (found == null || !app.saved.replace(paired, found)) {
            throw new Computer.Failure("The computer you paired with didn't answer there. Check the address, and that Silas is open and up to date.", 0);
        }
        app.link.restart();
        app.changed();
        return null;
    }

    private static Address parse(String typed) throws Computer.Failure {
        try {
            return Address.parse(typed);
        } catch (IllegalArgumentException error) {
            throw new Computer.Failure(error.getMessage(), 0);
        }
    }

    private void scanned(String text) {
        Integer id = scanning;
        scanning = null;
        if (id == null || page == null) return;
        if (text == null) {
            answer(page, id, null);
            return;
        }
        try {
            Address found = Address.parse(text);
            if (found.code == null) throw new IllegalArgumentException("That isn't Silas's pairing code. It's in Settings, Phones on your computer.");
            scanned = found;
            answer(page, id, json("address", found.base, "code", found.code));
        } catch (IllegalArgumentException error) {
            fail(page, id, "That isn't Silas's pairing code. It's in Settings, Phones on your computer.", 0);
        }
    }

    private void askAlerts() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && !app.alerts.allowed()) {
            notifications.launch(Manifest.permission.POST_NOTIFICATIONS);
        } else {
            pairing = false;
            alerts(true);
        }
    }

    private void alerts(boolean on) {
        app.saved.alerts(on);
        LinkService.refresh(this);
        app.link.refresh();
        changed();
    }

    @SuppressLint("BatteryLife")
    private void unrestrict() {
        try {
            startActivity(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + getPackageName())));
        } catch (ActivityNotFoundException error) {
            startActivity(new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS));
        }
    }

    private void browse(String url) {
        Uri to = Uri.parse(url);
        if (!"https".equals(to.getScheme()) && !"http".equals(to.getScheme())) return;
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, to).addCategory(Intent.CATEGORY_BROWSABLE));
        } catch (ActivityNotFoundException error) {
            // This phone has no browser.
        }
    }

    /** The page closes what is on top; without an answer, or when nothing is, Silas goes to the background. */
    private void back() {
        if (page == null || leaving != null) {
            moveTaskToBack(true);
            return;
        }
        leaving = () -> {
            leaving = null;
            moveTaskToBack(true);
        };
        app.main.postDelayed(leaving, BACK_ANSWER_MS);
        push(json("native", "back"));
    }

    private void light(boolean light) {
        root.setBackgroundColor(getColor(light ? R.color.day : R.color.night));
        var bars = WindowCompat.getInsetsController(getWindow(), root);
        bars.setAppearanceLightStatusBars(light);
        bars.setAppearanceLightNavigationBars(light);
    }

    private static Uri[] files(Intent data) {
        if (data == null) return null;
        List<Uri> picked = new ArrayList<>();
        ClipData clip = data.getClipData();
        for (int i = 0; clip != null && i < clip.getItemCount(); i++) picked.add(clip.getItemAt(i).getUri());
        if (picked.isEmpty() && data.getData() != null) picked.add(data.getData());
        return picked.isEmpty() ? null : picked.toArray(new Uri[0]);
    }
}
