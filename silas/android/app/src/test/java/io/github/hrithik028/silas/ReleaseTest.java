package io.github.hrithik028.silas;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;

import org.json.JSONException;
import org.junit.Test;

public class ReleaseTest {
    private static final String SHA = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    @Test
    public void aReleaseNamesItsDownload() throws Exception {
        Release release = Release.parse("{\"version\":\"0.21.3\",\"versionCode\":21003,\"sha256\":\"" + SHA + "\",\"size\":5}");
        assertEquals(21003, release.code);
        assertEquals("https://x/releases/download/silas-v0.21.3/Silas-android.apk", release.url("https://x/releases"));
    }

    @Test
    public void anythingElseIsRefused() {
        assertThrows(JSONException.class, () -> Release.parse("<html>"));
        assertThrows(JSONException.class, () -> Release.parse("{\"version\":\"../1\",\"versionCode\":1,\"sha256\":\"" + SHA + "\",\"size\":5}"));
        assertThrows(JSONException.class, () -> Release.parse("{\"version\":\"1.0.0\",\"versionCode\":1,\"sha256\":\"x\",\"size\":5}"));
    }
}
