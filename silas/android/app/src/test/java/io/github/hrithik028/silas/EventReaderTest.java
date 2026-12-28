package io.github.hrithik028.silas;

import static org.junit.Assert.assertEquals;

import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import org.junit.Test;

public class EventReaderTest {
    @Test
    public void eventsAreReadAndKeepAlivesSkipped() throws Exception {
        String stream = ": open\n\ndata: {\"event\":\"a\"}\n\n: keep-alive\n\nevent: resync\ndata: {}\n\ndata: {\"event\":\"é\"}\n\ndata: {\"cut";
        List<String> seen = new ArrayList<>();
        EventReader.read(new ByteArrayInputStream(stream.getBytes(StandardCharsets.UTF_8)), new EventReader.Sink() {
            @Override
            public void event(String json) {
                seen.add(json);
            }

            @Override
            public void missed() {
                seen.add("missed");
            }
        });
        assertEquals(Arrays.asList("{\"event\":\"a\"}", "missed", "{\"event\":\"é\"}", "{\"cut"), seen);
    }
}
