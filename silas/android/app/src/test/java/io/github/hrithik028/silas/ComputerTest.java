package io.github.hrithik028.silas;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.io.IOException;
import okhttp3.mockwebserver.Dispatcher;
import okhttp3.mockwebserver.MockResponse;
import okhttp3.mockwebserver.MockWebServer;
import okhttp3.mockwebserver.RecordedRequest;
import okhttp3.tls.HandshakeCertificates;
import okhttp3.tls.HeldCertificate;
import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;

public class ComputerTest {
    private final MockWebServer server = new MockWebServer();
    private String base;
    private String key;

    @Before
    public void start() throws Exception {
        key = certify(server);
        server.start();
        base = "https://127.0.0.1:" + server.getPort();
    }

    @After
    public void stop() throws Exception {
        server.shutdown();
    }

    private static String certify(MockWebServer server) throws Exception {
        HeldCertificate held = new HeldCertificate.Builder().commonName("rcgen self signed cert").build();
        server.useHttps(new HandshakeCertificates.Builder().heldCertificate(held).build().sslSocketFactory(), false);
        return Computer.hex(java.security.MessageDigest.getInstance("SHA-256").digest(held.certificate().getEncoded()));
    }

    private Pairing paired() {
        return new Pairing(base, "mine", key);
    }

    private void answer(int status, String body) {
        server.enqueue(new MockResponse().setResponseCode(status).setBody(body));
    }

    /** A computer that knows {@code token} and proves it with {@code certificate}. */
    private void proves(String token, String certificate) {
        server.setDispatcher(new Dispatcher() {
            @Override
            public MockResponse dispatch(RecordedRequest request) {
                String nonce = request.getRequestUrl().queryParameter("nonce");
                if (nonce == null) return new MockResponse().setResponseCode(400).setBody("\"Bad nonce\"");
                return new MockResponse().setBody("{\"proofs\":[\"" + Computer.proof(token, nonce) + "\"],\"secure\":[\"x\",\"" + Computer.secureProof(token, nonce, certificate) + "\"]}");
            }
        });
    }

    /** Silas on the computer computes the same proofs; the test in devices.rs checks these same values. */
    @Test
    public void theProofsAreTheOnesTheComputerSends() {
        String nonce = "00112233445566778899aabbccddeeff";
        assertEquals("33ed3f15cc0bcad3147293ec3efd52d00538dcdb67fe72b4fe5364eaf5cc3fe4", Computer.proof("token", nonce));
        assertEquals("09cc0ca403c0042cafb9a2bc9f27cab639d3749d6ee81a838c6b6128642a5744", Computer.secureProof("token", nonce, Computer.sha256("certificate")));
    }

    @Test
    public void onlyThePairedComputerIsKnownAndTheTokenStaysHere() throws Exception {
        proves("mine", key);
        Pairing found = Computer.recognize(Address.parse(base), "mine");
        assertEquals(key, found.key);
        assertEquals(base, found.address);
        assertNull(Computer.recognize(Address.parse(base), "another"));
        assertNull(server.takeRequest().getHeader("Authorization"));
    }

    @Test
    public void aProofPassedOnFromTheRealComputerIsRefused() {
        proves("mine", Computer.sha256("the real computer's certificate"));
        assertNull(Computer.recognize(Address.parse(base), "mine"));
    }

    @Test
    public void anotherCertificateGetsNothing() throws Exception {
        MockWebServer thief = new MockWebServer();
        certify(thief);
        thief.start();
        Pairing moved = new Pairing("https://127.0.0.1:" + thief.getPort(), "mine", key);
        assertThrows(Computer.Failure.class, () -> Computer.invoke(moved, "bot_get", "{}"));
        IOException refused = assertThrows(IOException.class, () -> Computer.open(moved, "/api/events", 2_000, 2_000).getResponseCode());
        assertTrue(Trust.changed(refused));
        assertEquals(0, thief.getRequestCount());
        thief.shutdown();
    }

    @Test
    public void pairingTrustsTheScannedCertificateOnly() throws Exception {
        answer(200, "{\"token\":\"new\"}");
        Pairing made = Computer.pair(Address.parse(base + "/?key=" + key + "#pair=123456"), "123456", "Phone");
        assertEquals("new", made.token);
        assertEquals(key, made.key);
        assertEquals("{\"code\":\"123456\",\"name\":\"Phone\"}", new JSONObject(server.takeRequest().getBody().readUtf8()).toString());
        Address other = Address.parse(base + "/?key=" + Computer.sha256("other") + "#pair=123456");
        assertThrows(Computer.Failure.class, () -> Computer.pair(other, "123456", "Phone"));
        assertEquals(1, server.getRequestCount());
    }

    @Test
    public void aTypedCodeKeepsTheCertificateItMet() throws Exception {
        answer(400, "\"Bad nonce\"");
        answer(200, "{\"token\":\"new\"}");
        assertEquals(key, Computer.pair(Address.parse(base), "123456", "Phone").key);
    }

    @Test
    public void aComputerThatCannotEncryptIsNotPairedWith() throws Exception {
        try (java.net.ServerSocket old = new java.net.ServerSocket(0)) {
            new Thread(() -> {
                try (java.net.Socket phone = old.accept()) {
                    phone.getInputStream().read(new byte[64 * 1024]);
                    phone.getOutputStream().write("HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n".getBytes());
                } catch (IOException error) {
                    // The phone hung up first.
                }
            }).start();
            Address to = Address.parse("127.0.0.1:" + old.getLocalPort());
            assertEquals(Computer.OUTDATED, assertThrows(Computer.Failure.class, () -> Computer.pair(to, "123456", "Phone")).getMessage());
        }
    }

    @Test
    public void aPairingFromBeforeEncryptionStillWorks() throws Exception {
        MockWebServer old = new MockWebServer();
        old.start();
        old.enqueue(new MockResponse().setBody("null"));
        Pairing open = new Pairing("http://127.0.0.1:" + old.getPort(), "mine", null);
        assertTrue(open.open());
        assertEquals(JSONObject.NULL, Computer.invoke(open, "nothing", "{}"));
        assertNull(Computer.recognize("https://127.0.0.1:" + old.getPort(), "mine", 2_000));
        old.shutdown();
    }

    @Test
    public void anOlderSilasThatAnswersWithItsPageIsNotKnown() {
        answer(200, "<!doctype html><title>Silas</title>");
        assertNull(Computer.recognize(Address.parse(base), "mine"));
    }

    @Test
    public void aCommandsAnswerComesBack() throws Exception {
        answer(200, "{\"name\":\"Nova\"}");
        answer(200, "null");
        assertEquals("Nova", ((JSONObject) Computer.invoke(paired(), "bot_get", "{}")).getString("name"));
        assertEquals("Bearer mine", server.takeRequest().getHeader("Authorization"));
        assertNotNull(Computer.invoke(paired(), "nothing", "{}"));
    }

    @Test
    public void theComputersReasonComesBack() {
        answer(400, "\"Open Silas on your computer to do this.\"");
        answer(401, "\"Pair this device again.\"");
        assertEquals("Open Silas on your computer to do this.", assertThrows(Computer.Failure.class, () -> Computer.invoke(paired(), "key_save", "{}")).getMessage());
        assertEquals(401, assertThrows(Computer.Failure.class, () -> Computer.invoke(paired(), "old", "{}")).status);
        assertThrows(Computer.Failure.class, () -> Computer.invoke(paired(), "../pair", "{}"));
        assertEquals(2, server.getRequestCount());
    }

    @Test
    public void aComputerThatIsOffIsNamedInTheReason() throws Exception {
        server.shutdown();
        assertEquals(Computer.UNREACHABLE, assertThrows(Computer.Failure.class, () -> Computer.invoke(paired(), "x", "{}")).getMessage());
    }
}
