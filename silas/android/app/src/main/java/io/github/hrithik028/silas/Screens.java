package io.github.hrithik028.silas;

import android.content.res.AssetManager;
import android.net.Uri;
import android.webkit.WebResourceResponse;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.util.HashMap;
import java.util.Map;

/** Serves the screens packed in the app to its web view. Nothing else is ever loaded there. */
final class Screens {
    static final String ORIGIN = "https://silas.app.internal";
    private static final String POLICY = "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; "
            + "font-src 'self' data:; connect-src 'none'; frame-src 'none'; form-action 'none'";

    private final AssetManager assets;

    Screens(AssetManager assets) {
        this.assets = assets;
    }

    static boolean owns(Uri url) {
        return "https".equals(url.getScheme()) && "silas.app.internal".equals(url.getAuthority());
    }

    WebResourceResponse get(Uri url) {
        Map<String, String> headers = new HashMap<>();
        headers.put("Content-Security-Policy", POLICY);
        headers.put("X-Content-Type-Options", "nosniff");
        String path = url.getPath() == null || url.getPath().equals("/") ? "/index.html" : url.getPath();
        try {
            if (!owns(url) || path.contains("..")) throw new IOException("Not one of the app's files");
            return new WebResourceResponse(type(path), "utf-8", 200, "OK", headers, assets.open("www" + path));
        } catch (IOException error) {
            return new WebResourceResponse("text/plain", "utf-8", 404, "Not Found", headers, new ByteArrayInputStream(new byte[0]));
        }
    }

    static String type(String path) {
        switch (path.substring(path.lastIndexOf('.') + 1)) {
            case "html": return "text/html";
            case "js": return "text/javascript";
            case "css": return "text/css";
            case "svg": return "image/svg+xml";
            case "png": return "image/png";
            case "woff2": return "font/woff2";
            case "webmanifest": return "application/manifest+json";
            default: return "application/octet-stream";
        }
    }
}
