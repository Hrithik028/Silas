package io.github.hrithik028.silas;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;

import org.junit.Test;

public class AlertRulesTest {
    private static final String DONE = "{\"event\":\"reply:done\",\"payload\":{\"chatId\":\"c1\",\"botId\":\"b1\",\"message\":{\"text\":\"**Done**, see [it](https://x.y)\"},\"actions\":[],\"more\":false}}";
    private static final String TOLD = "{\"event\":\"phone:alert\",\"payload\":{\"chatId\":\"c1\",\"title\":\"Nova replied\",\"body\":\"Done\"}}";

    private long now = 100_000;
    private final AlertRules rules = new AlertRules(id -> id.equals("b1") ? "Nova" : null, () -> now);

    @Test
    public void aReplyAlertsOnceInAChatThisPhoneWroteIn() {
        assertNull(rules.from(DONE));
        rules.wrote("c1");
        AlertRules.Alert alert = rules.from(DONE);
        assertEquals("c1", alert.chatId);
        assertEquals("Nova replied", alert.title);
        assertEquals("Done, see it", alert.body);
        assertNull(rules.from(DONE));
    }

    @Test
    public void theComputersAlertAboutTheSameReplyIsNotASecondOne() {
        rules.wrote("c1");
        assertNotNull(rules.from(DONE));
        assertNull(rules.from(TOLD));
        now += 10_000;
        assertNotNull(rules.from(TOLD));
    }

    @Test
    public void aStepWaitingRightAfterAReplyStillAlerts() {
        assertNotNull(rules.from(TOLD));
        assertNotNull(rules.from(TOLD.replace("replied", "needs your OK")));
    }

    @Test
    public void aStepWaitingForThePersonAlerts() {
        String ask = "{\"event\":\"approval:request\",\"payload\":{\"chatId\":\"c1\",\"botId\":\"b9\"}}";
        assertNull(rules.from(ask));
        rules.wrote("c1");
        assertEquals("Your bot needs your OK", rules.from(ask).title);
    }

    @Test
    public void piecesUnknownEventsAndBrokenTextStayQuiet() {
        rules.wrote("c1");
        assertNull(rules.from("{\"event\":\"reply:delta\",\"payload\":{\"chatId\":\"c1\",\"text\":\"D\"}}"));
        assertNull(rules.from("{\"event\":\"page:shared\",\"payload\":null}"));
        assertNull(rules.from("{\"cut"));
        assertNull(rules.from(DONE.replace("\"more\":false", "\"more\":true")));
        assertNotNull(rules.from(DONE));
    }
}
