package io.github.hrithik028.silas;

import org.json.JSONException;
import org.json.JSONObject;

/** The newest app, as {@code silas-android.json} in the newest release describes it. */
final class Release {
    final String version;
    final int code;
    final String sha256;
    final long size;

    private Release(String version, int code, String sha256, long size) {
        this.version = version;
        this.code = code;
        this.sha256 = sha256;
        this.size = size;
    }

    static Release parse(String json) throws JSONException {
        JSONObject from = new JSONObject(json);
        String version = from.getString("version");
        String sha256 = from.getString("sha256");
        if (!version.matches("\\d+\\.\\d+\\.\\d+") || !sha256.matches("[0-9a-f]{64}")) throw new JSONException("Not a release");
        return new Release(version, from.getInt("versionCode"), sha256, from.getLong("size"));
    }

    String url(String releases) {
        return releases + "/download/silas-v" + version + "/Silas-android.apk";
    }
}
