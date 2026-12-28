package io.github.hrithik028.silas;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.Proxy;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import org.json.JSONTokener;

/** Requests to Silas on the computer. All of them block. */
final class Computer {
    static final String UNREACHABLE = "Can't reach Silas on your computer. Check that it's open and on the same Wi-Fi.";
    private static final int CONNECT_MS = 6_000;
    /** Commands answer once their work is done, and checking a connector or reading a page can take a while. */
    private static final int ANSWER_MS = 180_000;

    static final class Failure extends Exception {
        final int status;

        Failure(String text, int status) {
            super(text);
            this.status = status;
        }
    }

    private Computer() {}

    static HttpURLConnection open(String base, String path, String token, int connectMs, int readMs) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(base + path).openConnection(Proxy.NO_PROXY);
        connection.setInstanceFollowRedirects(false);
        connection.setUseCaches(false);
        connection.setConnectTimeout(connectMs);
        connection.setReadTimeout(readMs);
        if (token != null) connection.setRequestProperty("Authorization", "Bearer " + token);
        return connection;
    }

    /** Pairs with the code shown on the computer and returns this phone's token. */
    static String pair(String base, String code, String name) throws Failure {
        try {
            Object answer = post(base, "/api/pair", null, new JSONObject().put("code", code).put("name", name).toString());
            if (answer instanceof JSONObject) return ((JSONObject) answer).getString("token");
        } catch (JSONException error) {
            // Something other than Silas answered.
        }
        throw new Failure("Something else answered at that address. Check it in Silas on your computer.", 0);
    }

    /** Runs a Silas command and returns its JSON value. */
    static Object invoke(String base, String token, String command, String arguments) throws Failure {
        if (!command.matches("[a-z_]+")) throw new Failure("Open Silas on your computer to do this.", 0);
        return post(base, "/api/invoke/" + command, token, arguments);
    }

    private static Object post(String base, String path, String token, String body) throws Failure {
        HttpURLConnection connection = null;
        try {
            connection = open(base, path, token, CONNECT_MS, ANSWER_MS);
            byte[] bytes = body.getBytes(StandardCharsets.UTF_8);
            connection.setRequestMethod("POST");
            connection.setDoOutput(true);
            connection.setFixedLengthStreamingMode(bytes.length);
            connection.setRequestProperty("Content-Type", "application/json");
            try (OutputStream out = connection.getOutputStream()) {
                out.write(bytes);
            }
            int status = connection.getResponseCode();
            Object answer = value(status < 400 ? connection.getInputStream() : connection.getErrorStream());
            if (status == 200) return answer;
            throw new Failure(answer instanceof String ? (String) answer : "Silas on your computer couldn't do that.", status);
        } catch (IOException error) {
            throw new Failure(UNREACHABLE, 0);
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private static Object value(InputStream in) throws IOException {
        if (in == null) return JSONObject.NULL;
        try (InputStream body = in) {
            return new JSONTokener(new String(read(body), StandardCharsets.UTF_8)).nextValue();
        } catch (JSONException error) {
            return JSONObject.NULL;
        }
    }

    static byte[] read(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[16 * 1024];
        for (int n; (n = in.read(buffer)) > 0; ) out.write(buffer, 0, n);
        return out.toByteArray();
    }

    /** What the computer this phone is paired with answers to {@code nonce}. */
    static String proof(String token, String nonce) {
        return sha256("silas-hello:" + sha256(token) + ":" + nonce);
    }

    static String sha256(String text) {
        try {
            return hex(MessageDigest.getInstance("SHA-256").digest(text.getBytes(StandardCharsets.UTF_8)));
        } catch (NoSuchAlgorithmException error) {
            throw new IllegalStateException(error);
        }
    }

    static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder();
        for (byte b : bytes) out.append(String.format("%02x", b));
        return out.toString();
    }

    /**
     * Looks for the paired computer on this phone's own network after its address changed. Security invariant: the
     * token is never sent while looking; only the paired computer can answer with the right proof.
     */
    static String find(byte[] own, int port, String token) {
        ExecutorService pool = Executors.newFixedThreadPool(48);
        try {
            List<Future<String>> tries = new ArrayList<>();
            for (int last = 1; last < 255; last++) {
                if (last == (own[3] & 0xff)) continue;
                byte[] at = {own[0], own[1], own[2], (byte) last};
                tries.add(pool.submit(() -> {
                    String base = "http://" + InetAddress.getByAddress(at).getHostAddress() + ":" + port;
                    return knows(base, token) ? base : null;
                }));
            }
            for (Future<String> attempt : tries) {
                String base = attempt.get();
                if (base != null) return base;
            }
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
        } catch (Exception error) {
            // Nothing found; the next look tries again.
        } finally {
            pool.shutdownNow();
        }
        return null;
    }

    /** Whether the computer at {@code base} is the one that gave this phone {@code token}. */
    static boolean knows(String base, String token) {
        byte[] random = new byte[16];
        new SecureRandom().nextBytes(random);
        String nonce = hex(random);
        HttpURLConnection connection = null;
        try {
            connection = open(base, "/api/hello?nonce=" + nonce, null, 700, 2_000);
            if (connection.getResponseCode() != 200) return false;
            Object answer = value(connection.getInputStream());
            JSONArray proofs = answer instanceof JSONObject ? ((JSONObject) answer).optJSONArray("proofs") : null;
            String wanted = proof(token, nonce);
            for (int i = 0; proofs != null && i < proofs.length(); i++) {
                if (wanted.equals(proofs.optString(i))) return true;
            }
        } catch (IOException | RuntimeException error) {
            return false;
        } finally {
            if (connection != null) connection.disconnect();
        }
        return false;
    }
}
