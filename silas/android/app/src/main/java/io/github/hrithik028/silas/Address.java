package io.github.hrithik028.silas;

import java.net.URI;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Where Silas answers on the computer, from a pairing code or typed by hand. */
final class Address {
    static final int PORT = 8740;
    private static final Pattern IPV4 = Pattern.compile("(\\d{1,3})\\.(\\d{1,3})\\.(\\d{1,3})\\.(\\d{1,3})");

    final String base;
    /** The six digits after {@code #pair=}, or null. */
    final String code;

    private Address(String base, String code) {
        this.base = base;
        this.code = code;
    }

    /**
     * Security invariant: plain HTTP is accepted only for addresses on a private network, so the pairing never
     * crosses the internet unencrypted.
     */
    static Address parse(String text) {
        String typed = text.trim();
        URI uri;
        try {
            uri = URI.create(typed.matches("(?i)[a-z][a-z0-9+.-]*://.*") ? typed : "http://" + typed);
        } catch (IllegalArgumentException error) {
            throw new IllegalArgumentException("That isn't an address. It looks like 192.168.1.24:8740.");
        }
        String scheme = uri.getScheme().toLowerCase(Locale.ROOT);
        String host = uri.getHost();
        if (host == null || uri.getUserInfo() != null || !(scheme.equals("http") || scheme.equals("https"))) {
            throw new IllegalArgumentException("That isn't an address. It looks like 192.168.1.24:8740.");
        }
        host = host.toLowerCase(Locale.ROOT);
        if (scheme.equals("http") && !isPrivate(host)) {
            throw new IllegalArgumentException("Silas connects only over your own network or an https address.");
        }
        int port = uri.getPort();
        if (port < 0 && scheme.equals("http")) port = PORT;
        String fragment = uri.getFragment();
        String code = fragment != null && fragment.matches("pair=\\d{6}") ? fragment.substring(5) : null;
        return new Address(scheme + "://" + host + (port < 0 ? "" : ":" + port), code);
    }

    static boolean isPrivate(String host) {
        Matcher ip = IPV4.matcher(host);
        if (!ip.matches()) {
            return !host.contains(":") && !host.matches("[\\d.]*")
                    && (!host.contains(".") || host.endsWith(".local") || host.endsWith(".lan") || host.endsWith(".ts.net"));
        }
        int[] part = new int[4];
        for (int i = 0; i < 4; i++) {
            part[i] = Integer.parseInt(ip.group(i + 1));
            if (part[i] > 255) return false;
        }
        return part[0] == 10
                || part[0] == 127
                || (part[0] == 172 && part[1] >= 16 && part[1] <= 31)
                || (part[0] == 192 && part[1] == 168)
                || (part[0] == 169 && part[1] == 254)
                || (part[0] == 100 && part[1] >= 64 && part[1] <= 127);
    }

    /** The port to look on when the computer got a new address, or -1 when this isn't an address a router hands out. */
    static int lanPort(String base) {
        URI uri = URI.create(base);
        return "http".equals(uri.getScheme()) && IPV4.matcher(uri.getHost()).matches() ? uri.getPort() : -1;
    }
}
