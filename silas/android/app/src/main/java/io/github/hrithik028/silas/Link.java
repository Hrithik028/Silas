package io.github.hrithik028.silas;

import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import java.io.IOException;
import java.net.HttpURLConnection;
import java.net.Inet4Address;

/** Keeps the event stream from the computer open while the person looks at Silas or wants alerts. */
final class Link {
    /** The computer sends a keep-alive every 15 seconds. */
    private static final int SILENCE_MS = 45_000;
    private static final long LONGEST_WAIT_MS = 5 * 60_000;
    private static final long LONGEST_OPEN_WAIT_MS = 10_000;
    private static final long LOOK_EVERY_MS = 60_000;

    private final Silas app;
    private final ConnectivityManager networks;
    private Thread thread;
    private HttpURLConnection stream;
    private int generation;
    private long lastLook;
    private volatile boolean connected;

    Link(Silas app) {
        this.app = app;
        networks = app.getSystemService(ConnectivityManager.class);
        networks.registerDefaultNetworkCallback(new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                synchronized (Link.this) {
                    lastLook = 0;
                    Link.this.notifyAll();
                }
            }
        });
    }

    boolean connected() {
        return connected;
    }

    private boolean wanted() {
        return app.saved.token() != null && (app.screen != null || (app.saved.alerts() && app.alerts.allowed()));
    }

    /** Starts, stops or hurries the connection after the screen, pairing or alerts changed. */
    synchronized void refresh() {
        if (wanted()) {
            if (thread == null) {
                int mine = ++generation;
                thread = new Thread(() -> run(mine), "silas-link");
                thread.start();
            }
            notifyAll();
        } else {
            stop();
        }
    }

    /** Connects again, to a new address. */
    synchronized void restart() {
        stop();
        refresh();
    }

    private void stop() {
        generation++;
        thread = null;
        HttpURLConnection open = stream;
        stream = null;
        if (open != null) app.work.execute(open::disconnect);
        notifyAll();
        set(false);
    }

    private void set(boolean now) {
        if (connected == now) return;
        connected = now;
        app.changed();
    }

    private synchronized boolean current(int mine) {
        return mine == generation;
    }

    private void run(int mine) {
        long wait = 1_000;
        while (current(mine)) {
            String address = app.saved.address();
            String token = app.saved.token();
            if (address == null || token == null) return;
            HttpURLConnection connection = null;
            try {
                connection = Computer.open(address, "/api/events", token, 6_000, SILENCE_MS);
                synchronized (this) {
                    if (mine != generation) return;
                    stream = connection;
                }
                int status = connection.getResponseCode();
                if (status == 401) {
                    if (current(mine)) app.unpair();
                    return;
                }
                if (status != 200) throw new IOException("status " + status);
                wait = 1_000;
                synchronized (this) {
                    if (mine != generation) return;
                    set(true);
                }
                missed();
                EventReader.read(connection.getInputStream(), new EventReader.Sink() {
                    @Override
                    public void event(String json) {
                        if (current(mine)) Link.this.event(json);
                    }

                    @Override
                    public void missed() {
                        Link.this.missed();
                    }
                });
            } catch (IOException | RuntimeException error) {
                // The computer slept, Silas closed or the phone left the Wi-Fi: try again.
            } finally {
                if (connection != null) connection.disconnect();
            }
            synchronized (this) {
                if (mine != generation) return;
                stream = null;
                set(false);
            }
            if (look(mine, address, token)) continue;
            synchronized (this) {
                if (mine != generation) return;
                try {
                    wait(app.screen != null ? Math.min(wait, LONGEST_OPEN_WAIT_MS) : wait);
                } catch (InterruptedException error) {
                    return;
                }
            }
            wait = Math.min(wait * 2, LONGEST_WAIT_MS);
        }
    }

    private void event(String json) {
        app.main.post(() -> {
            if (app.screen != null) app.screen.event(json);
        });
        app.alerts.event(json);
    }

    private void missed() {
        app.main.post(() -> {
            if (app.screen != null) app.screen.missed();
        });
    }

    /** While the person waits, looks for the computer at another address on this Wi-Fi. */
    private boolean look(int mine, String address, String token) {
        int port = Address.lanPort(address);
        long now = System.currentTimeMillis();
        synchronized (this) {
            if (port < 0 || app.screen == null || now - lastLook < LOOK_EVERY_MS) return false;
            lastLook = now;
        }
        byte[] own = wifiAddress();
        if (own == null) return false;
        String found = Computer.find(own, port, token);
        synchronized (this) {
            if (found == null || found.equals(address) || mine != generation) return false;
            app.saved.address(found);
        }
        app.changed();
        return true;
    }

    private byte[] wifiAddress() {
        Network network = networks.getActiveNetwork();
        NetworkCapabilities can = networks.getNetworkCapabilities(network);
        LinkProperties properties = networks.getLinkProperties(network);
        if (can == null || properties == null || can.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return null;
        if (!can.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) && !can.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) return null;
        for (LinkAddress address : properties.getLinkAddresses()) {
            if (address.getAddress() instanceof Inet4Address && address.getAddress().isSiteLocalAddress()) return address.getAddress().getAddress();
        }
        return null;
    }
}
