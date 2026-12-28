package io.github.hrithik028.silas;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import okhttp3.mockwebserver.Dispatcher;
import okhttp3.mockwebserver.MockResponse;
import okhttp3.mockwebserver.MockWebServer;
import okhttp3.mockwebserver.RecordedRequest;
import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;

public class ComputerTest {
    private final MockWebServer server = new MockWebServer();
    private String base;

    @Before
    public void start() throws Exception {
        server.start();
        base = "http://" + server.getHostName() + ":" + server.getPort();
    }

    @After
    public void stop() throws Exception {
        server.shutdown();
    }

    private void answer(int status, String body) {
        server.enqueue(new MockResponse().setResponseCode(status).setBody(body));
    }

    /** Silas on the computer computes the same proof; the test in devices.rs checks this same value. */
    @Test
    public void aProofIsTheOneTheComputerSends() {
        assertEquals("33ed3f15cc0bcad3147293ec3efd52d00538dcdb67fe72b4fe5364eaf5cc3fe4", Computer.proof("token", "00112233445566778899aabbccddeeff"));
    }

    @Test
    public void onlyThePairedComputerIsKnownAndTheTokenStaysHere() throws Exception {
        server.setDispatcher(new Dispatcher() {
            @Override
            public MockResponse dispatch(RecordedRequest request) {
                String nonce = request.getRequestUrl().queryParameter("nonce");
                return new MockResponse().setBody("{\"app\":\"silas\",\"proofs\":[\"x\",\"" + Computer.proof("mine", nonce) + "\"]}");
            }
        });
        assertTrue(Computer.knows(base, "mine"));
        assertFalse(Computer.knows(base, "another"));
        assertNull(server.takeRequest().getHeader("Authorization"));
    }

    @Test
    public void anOlderSilasThatAnswersWithItsPageIsNotKnown() {
        answer(200, "<!doctype html><title>Silas</title>");
        assertFalse(Computer.knows(base, "mine"));
    }

    @Test
    public void aCommandsAnswerComesBack() throws Exception {
        answer(200, "{\"name\":\"Nova\"}");
        answer(200, "null");
        assertEquals("Nova", ((JSONObject) Computer.invoke(base, "t", "bot_get", "{}")).getString("name"));
        assertEquals("Bearer t", server.takeRequest().getHeader("Authorization"));
        assertEquals(JSONObject.NULL, Computer.invoke(base, "t", "nothing", "{}"));
    }

    @Test
    public void theComputersReasonComesBack() {
        answer(400, "\"Open Silas on your computer to do this.\"");
        answer(401, "\"Pair this device again.\"");
        assertEquals("Open Silas on your computer to do this.", assertThrows(Computer.Failure.class, () -> Computer.invoke(base, "t", "key_save", "{}")).getMessage());
        assertEquals(401, assertThrows(Computer.Failure.class, () -> Computer.invoke(base, "t", "old", "{}")).status);
        assertThrows(Computer.Failure.class, () -> Computer.invoke(base, "t", "../pair", "{}"));
        assertEquals(2, server.getRequestCount());
    }

    @Test
    public void aComputerThatIsOffIsNamedInTheReason() throws Exception {
        server.shutdown();
        assertEquals(Computer.UNREACHABLE, assertThrows(Computer.Failure.class, () -> Computer.invoke(base, "t", "x", "{}")).getMessage());
    }
}
