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
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;
import javax.net.ssl.SSLException;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import org.json.JSONTokener;

/** Requests to Silas on the computer. All of them block. */
final class Computer {
    static final String UNREACHABLE = "Can't reach Silas on your computer. Check that it's open and on the same Wi-Fi.";
    static final String OUTDATED = "Silas on your computer can't encrypt the connection yet. Update it there, then try again.";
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

    /** Security invariant: a token travels only over an encrypted connection, except in a pairing that is still {@link Pairing#open}. */
    static HttpURLConnection open(Pairing to, String path, int connectMs, int readMs) throws IOException {
        return open(to.address, path, to.token, to.key == null ? null : Trust.only(to.key), connectMs, readMs);
    }

    private static HttpURLConnection open(String base, String path, String token, Trust trust, int connectMs, int readMs) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(base + path).openConnection(Proxy.NO_PROXY);
        connection.setInstanceFollowRedirects(false);
        connection.setUseCaches(false);
        connection.setConnectTimeout(connectMs);
        connection.setReadTimeout(readMs);
        if (trust != null) trust.secure(connection);
        if (token != null) connection.setRequestProperty("Authorization", "Bearer " + token);
        return connection;
    }

    /**
     * Pairs with the code shown on the computer. Known open risk: a scanned code names the computer's certificate, but
     * after typing the code this phone trusts whichever computer answers first.
     */
    static Pairing pair(Address to, String code, String name) throws Failure {
        String key = to.key;
        try {
            if (key == null && to.direct) key = meet(to.base);
            Object answer = post(to.base, "/api/pair", null, key == null ? null : Trust.only(key), new JSONObject().put("code", code).put("name", name).toString());
            if (answer instanceof JSONObject) return new Pairing(to.base, ((JSONObject) answer).getString("token"), key);
        } catch (SSLException error) {
            throw new Failure(OUTDATED, 0);
        } catch (IOException error) {
            throw new Failure(UNREACHABLE, 0);
        } catch (JSONException error) {
            // Something other than Silas answered.
        }
        throw new Failure("Something else answered at that address. Check it in Silas on your computer.", 0);
    }

    /** The fingerprint of the certificate at {@code base}, which nothing vouches for yet. */
    private static String meet(String base) throws IOException {
        Trust trust = Trust.anyone();
        HttpURLConnection connection = open(base, "/api/hello", null, trust, CONNECT_MS, CONNECT_MS);
        try {
            connection.getResponseCode();
            if (trust.seen == null) throw new IOException("no certificate");
            return trust.seen;
        } finally {
            connection.disconnect();
        }
    }

    /** Runs a Silas command and returns its JSON value. */
    static Object invoke(Pairing to, String command, String arguments) throws Failure {
        if (!command.matches("[a-z_]+")) throw new Failure("Open Silas on your computer to do this.", 0);
        try {
            return post(to.address, "/api/invoke/" + command, to.token, to.key == null ? null : Trust.only(to.key), arguments);
        } catch (IOException error) {
            throw new Failure(UNREACHABLE, 0);
        }
    }

    private static Object post(String base, String path, String token, Trust trust, String body) throws Failure, IOException {
        HttpURLConnection connection = null;
        try {
            connection = open(base, path, token, trust, CONNECT_MS, ANSWER_MS);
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

    /** The same, tied to the certificate this phone sees, so nobody in between can pass it off as their own. */
    static String secureProof(String token, String nonce, String key) {
        try {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(sha256(token).getBytes(StandardCharsets.UTF_8), "HmacSHA256"));
            return hex(mac.doFinal(("silas-tls:" + nonce + ":" + key).getBytes(StandardCharsets.UTF_8)));
        } catch (GeneralSecurityException error) {
            throw new IllegalStateException(error);
        }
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
    static Pairing find(byte[] own, int port, Pairing paired) {
        ExecutorService pool = Executors.newFixedThreadPool(48);
        try {
            List<Future<Pairing>> tries = new ArrayList<>();
            for (int last = 1; last < 255; last++) {
                if (last == (own[3] & 0xff)) continue;
                byte[] at = {own[0], own[1], own[2], (byte) last};
                tries.add(pool.submit(() -> {
                    String host = InetAddress.getByAddress(at).getHostAddress() + ":" + port;
                    Pairing found = recognize("https://" + host, paired.token, 700);
                    if (found != null || !paired.open()) return found;
                    return proven("http://" + host, paired.token, null, "proofs", 700) ? new Pairing("http://" + host, paired.token, null) : null;
                }));
            }
            for (Future<Pairing> attempt : tries) {
                Pairing found = attempt.get();
                if (found != null) return found;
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

    /** The pairing with the computer at {@code to}, once it proved that it gave this phone {@code token}, or null. */
    static Pairing recognize(Address to, String token) {
        if (to.direct) return recognize(to.base, token, CONNECT_MS);
        return proven(to.base, token, null, "proofs", CONNECT_MS) ? new Pairing(to.base, token, null) : null;
    }

    /**
     * The same for Silas's own certificate, whichever it is by now. Security invariant: the computer has to prove the
     * token and this very certificate together before the phone trusts it.
     */
    static Pairing recognize(String base, String token, int connectMs) {
        Trust trust = Trust.anyone();
        return proven(base, token, trust, "secure", connectMs) ? new Pairing(base, token, trust.seen) : null;
    }

    private static boolean proven(String base, String token, Trust trust, String kind, int connectMs) {
        byte[] random = new byte[16];
        new SecureRandom().nextBytes(random);
        String nonce = hex(random);
        HttpURLConnection connection = null;
        try {
            connection = open(base, "/api/hello?nonce=" + nonce, null, trust, connectMs, Math.max(2_000, connectMs));
            if (connection.getResponseCode() != 200) return false;
            Object answer = value(connection.getInputStream());
            JSONArray proofs = answer instanceof JSONObject ? ((JSONObject) answer).optJSONArray(kind) : null;
            String wanted = trust == null ? proof(token, nonce) : secureProof(token, nonce, trust.seen);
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
