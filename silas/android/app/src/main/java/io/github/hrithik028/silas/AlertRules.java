package io.github.hrithik028.silas;

import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;
import java.util.function.LongSupplier;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Which events become notifications. The computer sends {@code phone:alert} while nobody is looking at Silas there; a
 * chat this phone wrote in alerts either way, since its answer is wanted here.
 */
final class AlertRules {
    static final class Alert {
        final String chatId;
        final String title;
        final String body;

        Alert(String chatId, String title, String body) {
            this.chatId = chatId;
            this.title = title;
            this.body = body;
        }
    }

    interface Names {
        /** The bot's name, or null when it isn't known. */
        String of(String botId);
    }

    /** A reply here and the computer's own alert about it arrive together. */
    private static final long SAME_MS = 4_000;
    /** How both the computer and this phone end the title of an alert for a waiting step. */
    private static final String NEEDS_YOU = " needs your OK";

    private final Names names;
    private final LongSupplier clock;
    private final Map<String, Long> told = new HashMap<>();
    private final Set<String> asked = new HashSet<>();

    AlertRules(Names names, LongSupplier clock) {
        this.names = names;
        this.clock = clock;
    }

    /** The person wrote in this chat on this phone. */
    synchronized void wrote(String chatId) {
        asked.add(chatId);
    }

    /** The alert an event calls for, or null. */
    synchronized Alert from(String json) {
        Alert alert = read(json);
        if (alert == null) return null;
        long now = clock.getAsLong();
        Long before = told.put(alert.chatId + (alert.title.endsWith(NEEDS_YOU) ? NEEDS_YOU : ""), now);
        return before != null && now - before < SAME_MS ? null : alert;
    }

    private Alert read(String json) {
        try {
            // Replies arrive word by word; those pieces never alert.
            if (json.startsWith("{\"event\":\"reply:delta\"")) return null;
            JSONObject message = new JSONObject(json);
            JSONObject payload = message.optJSONObject("payload");
            if (payload == null) return null;
            String chatId = payload.optString("chatId");
            switch (message.getString("event")) {
                case "phone:alert":
                    return new Alert(chatId, payload.getString("title"), plain(payload.optString("body")));
                case "reply:done":
                    if (payload.optBoolean("more")) return null;
                    JSONObject said = payload.optJSONObject("message");
                    if (!asked.remove(chatId) || said == null) return null;
                    return new Alert(chatId, name(payload) + " replied", plain(said.optString("text")));
                case "reply:error":
                    return asked.remove(chatId) ? new Alert(chatId, "A reply didn't finish", plain(payload.optString("error"))) : null;
                case "approval:request":
                    return asked.contains(chatId) ? new Alert(chatId, name(payload) + NEEDS_YOU, "Open Silas to answer.") : null;
                default:
                    return null;
            }
        } catch (JSONException error) {
            return null;
        }
    }

    private String name(JSONObject payload) {
        String name = payload.isNull("botId") ? null : names.of(payload.optString("botId"));
        return name == null ? "Your bot" : name;
    }

    static String plain(String markdown) {
        String text = markdown.replaceAll("\\[([^\\]]*)]\\([^)]*\\)", "$1").replaceAll("(?m)^\\s*(#+|>|[-*+])\\s+", "").replaceAll("[*`]|__", "").replaceAll("\\s+", " ").trim();
        return text.length() > 400 ? text.substring(0, 400) + "…" : text;
    }
}
