package io.github.hrithik028.silas;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;

/** Reads Silas's server-sent events. */
final class EventReader {
    interface Sink {
        void event(String json);

        /** The computer dropped events this phone was too slow to read. */
        void missed();
    }

    private EventReader() {}

    /** Reads until the stream ends or fails. */
    static void read(InputStream in, Sink sink) throws IOException {
        BufferedReader lines = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8));
        boolean named = false;
        for (String line; (line = lines.readLine()) != null; ) {
            if (line.isEmpty()) {
                named = false;
            } else if (line.startsWith("event: ")) {
                named = true;
                if (line.equals("event: resync")) sink.missed();
            } else if (line.startsWith("data: ") && !named) {
                sink.event(line.substring(6));
            }
        }
    }
}
